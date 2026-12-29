"""P13 host regressions; shell functions only, no Docker client or credentials."""
import hashlib
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

CTL = Path(__file__).resolve().parents[2] / 'scripts/container/thala-ctl.d'

class P13(unittest.TestCase):
    def test_image_rollback_preserves_latest_measurement_db(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, 'image-upgrade.json').write_text(json.dumps(dict(previous_image='old', backup='old.sqlite')))
            result = subprocess.run(['bash', '-c', f'''
source '{CTL}/common.sh'
source '{CTL}/rollback-image.sh'
export THALA_HOST_ROOT='{tmp}' THALA_CONTAINER=fixture THALA_STATE_VOLUME=fixture-state THALA_CTL=ctl
ctl() {{
 case "$*" in
  volume-key) echo 'OK volume_set=fixture state=complete';;
  *) echo 'OK';;
 esac
}}
docker() {{
 case "$*" in
  *control-evidence*) echo m5-control-2;;
  *json*.Config.Labels*) echo '{{"thala.daemon-protocol":"1","thala.monitor-wire":"1","thala.schema-range":"0..=6"}}';;
  run*'--entrypoint /opt/thala/bin/thala-daemon'*--build-info*) echo '{{"daemon_protocol":1,"monitor_wire":1,"schema_contract":{{"range":{{"readable_min":0,"readable_max":6,"writable_min":0,"writable_max":6}},"migration_target":6}}}}';;
  *installer-run*) echo fixture;;
  *State.Running*) echo true;;
  'inspect fixture-rollback-previous') return 1;;
  *) return 0;;
 esac
}}
export -f ctl docker
# Any invocation of disaster restore must leave a marker, even through a child bash.
bash() {{ echo RESTORE_ATTEMPTED; return 4; }}
thala_ctl_rollback_image old
'''], capture_output=True, text=True)
            self.assertNotIn('RESTORE_ATTEMPTED', result.stdout)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_pair_run_executes_independent_reviewer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / 'source'
            repo.mkdir()
            def git(*args):
                return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()
            git('init', '-q')
            git('config', 'user.email', 'fixture@example.invalid')
            git('config', 'user.name', 'fixture')
            (repo / '.thala/gates').mkdir(parents=True)
            gate = CTL.parents[2] / '.thala/gates/integration.json'
            (repo / '.thala/gates/integration.json').write_text(gate.read_text())
            git('add', '.')
            git('commit', '-qm', 'base')
            base, tree = git('rev-parse', 'HEAD'), git('rev-parse', 'HEAD^{tree}')
            scratch = root / 'scratch'
            (scratch / 'home').mkdir(parents=True)
            (scratch / 'prompt.md').write_text('build')
            definition = root / 'claude.json'
            definition.write_text(json.dumps(dict(harness='claude', launch_argv=['{model}', '{prompt}'])))
            versions = root / 'versions.json'
            versions.write_text(json.dumps(dict(claude='fixture')))
            executable = root / 'claude'
            executable.write_text('''#!/bin/bash
if [[ "$1" == builder ]]; then
 echo changed > feature.txt
 printf '%s\\n' "$CARGO_HOME" > "$HOME/builder-cargo-home"
 git add feature.txt
 git commit -qm candidate
 result=BUILT
else
 result=PASS
fi
printf '{"type":"result","result":"%s","num_turns":1,"usage":{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}\\n' "$result"
''')
            executable.chmod(0o755)
            cargo = root / 'cargo'
            cargo.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
record = dict(argv=sys.argv[1:], cargo_home=os.environ['CARGO_HOME'],
              target=os.environ['CARGO_TARGET_DIR'],
              profiles=[os.environ.get(key) for key in
                        ('CARGO_INCREMENTAL', 'CARGO_PROFILE_DEV_DEBUG', 'CARGO_PROFILE_TEST_DEBUG')],
              config=Path(os.environ['CARGO_HOME'], 'config.toml').read_text())
Path(os.environ['HOME'], 'gate.json').write_text(json.dumps(record))
sys.exit(0 if sys.argv[1] == 'test' and Path('feature.txt').is_file() else 1)
''')
            cargo.chmod(0o755)
            script = subprocess.check_output(['bash', '-c', f'source "{CTL}/m5-pair-run.sh"; thala_ctl_m5_pair_run_container_script'], text=True)
            import os
            vendor = root / 'cargo-vendor'  # R104-PE：第 12 個參數是 image 的 Cargo vendor 目錄
            vendor.mkdir()
            result = subprocess.run(['bash', '-c', script, 'fixture', str(scratch), str(repo), base, tree,
                'claude', 'builder', 'merge_commit', str(definition), str(versions), '', 'reviewer', str(vendor)],
                env=dict(os.environ, PATH=str(root) + ':/usr/bin:/bin'), capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            record = json.loads((scratch / 'home/gate.json').read_text())
            self.assertEqual(record['argv'], json.loads(gate.read_text())['how_to_execute'].split()[1:])
            self.assertEqual(record['profiles'], ['0', '0', '0'])
            self.assertNotEqual(record['cargo_home'], (scratch / 'home/builder-cargo-home').read_text().strip())
            self.assertEqual(Path(record['cargo_home']).parent, scratch)
            self.assertEqual(Path(record['target']).parent, scratch)
            self.assertFalse(Path(record['target']).is_relative_to(repo))
            self.assertEqual(record['config'], f'[source.crates-io]\nreplace-with = "thala-vendored"\n\n[source.thala-vendored]\ndirectory = "{vendor}"\n\n[net]\noffline = true\n')
            self.assertNotIn('scripts/gates.sh', script)
            self.assertTrue(json.loads((scratch / 'out/result.json').read_text())['integration_gate_passed'])
            review = json.loads((scratch / 'out/review-result.json').read_text())
            self.assertTrue(review['passed'])
            self.assertEqual(review['candidate_commit'], review['reviewed_commit'])
            self.assertGreaterEqual(review['finished_unix'], review['started_unix'])

    def test_pair_run_prepares_host_repo_and_rejects_tree_mismatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / 'source'
            repo.mkdir()
            def git(*args):
                return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()
            subprocess.check_call(['git', '-C', str(repo), 'init', '-q'])
            subprocess.check_call(['git', '-C', str(repo), 'config', 'user.email', 'fixture@example.invalid'])
            subprocess.check_call(['git', '-C', str(repo), 'config', 'user.name', 'fixture'])
            (repo / 'README.md').write_text('base\n')
            subprocess.check_call(['git', '-C', str(repo), 'add', 'README.md'])
            subprocess.check_call(['git', '-C', str(repo), 'commit', '-qm', 'base'])
            base = git('rev-parse', 'HEAD')
            tree = git('rev-parse', 'HEAD^{tree}')
            bare = root / 'source.git'
            subprocess.check_call(['git', 'clone', '--bare', str(repo), str(bare)])
            scratch = root / 'scratch'
            scratch.mkdir()
            for override in (str(bare), bare.as_uri()):
                with self.subTest(override=override):
                    env = dict(os.environ, THALA_M5_PAIR_SOURCE_URL=override)
                    prepared = subprocess.check_output(['bash', '-c', f'''
set -e
source "{CTL}/common.sh"
source "{CTL}/m5-pair-run.sh"
source_url="$(thala_ctl_m5_pair_run_source_url owner/repo)"
thala_ctl_m5_pair_run_prepare_source_repo "$source_url" "{scratch}/repo" "{base}" "{tree}"
git -C "{scratch}/repo" rev-parse HEAD
'''], env=env, text=True)
                    self.assertEqual(prepared.strip(), base)
            script = subprocess.check_output(['bash', '-c', f'source "{CTL}/m5-pair-run.sh"; declare -f thala_ctl_m5_pair_run_container_script'], env=env, text=True)
            self.assertNotIn('git clone', script)
            self.assertNotIn('https://github.com', script)
            # R103-F5：容器內 scratch 掛在 /scratch，傳給容器腳本的 repo 必須是容器內路徑，不是 host 路徑
            caller = subprocess.check_output(['bash', '-c', f'source "{CTL}/m5-pair-run.sh"; declare -f thala_ctl_m5_pair_run'], env=env, text=True)
            self.assertIn('/scratch /scratch/repo "$base_commit"', caller)
            self.assertNotIn('/scratch "$scratch/repo"', caller)
            result = subprocess.run(['bash', '-c', f'''
source "{CTL}/m5-pair-run.sh"
THALA_M5_PAIR_SOURCE_URL="$THALA_M5_PAIR_SOURCE_URL"
thala_ctl_m5_pair_run_prepare_source_repo "$THALA_M5_PAIR_SOURCE_URL" "{scratch}/repo-bad" "{base}" "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
'''], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 3)

    def test_pair_run_rejects_network_and_authenticated_source_overrides_before_git(self):
        for override in (
            'https://user:fixture-secret@example.invalid/repo.git',
            'https://example.invalid/repo.git',
            'ssh://example.invalid/repo.git',
            'user@example.invalid:repo.git',
            '/tmp/local@repo.git',
            'file:///tmp/local@repo.git',
            'file://example.invalid/repo.git',
            'ext::fixture-command',
        ):
            with self.subTest(override=override), tempfile.TemporaryDirectory() as tmp:
                marker = Path(tmp, 'git-called')
                result = subprocess.run(['bash', '-c', f'''
source "{CTL}/common.sh"
source "{CTL}/m5-pair-run.sh"
git() {{ touch "{marker}"; return 99; }}
source_url="$(thala_ctl_m5_pair_run_source_url owner/repo)" || exit $?
thala_ctl_m5_pair_run_prepare_source_repo "$source_url" "{tmp}/repo" base tree
'''], env=dict(os.environ, THALA_M5_PAIR_SOURCE_URL=override), capture_output=True, text=True)
                self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
                self.assertIn('FAILED', result.stdout + result.stderr)
                self.assertNotIn(override, result.stdout + result.stderr)
                self.assertFalse(marker.exists(), 'rejected override must never reach git')

    def test_pair_run_default_source_is_fixed_github_url(self):
        env = dict(os.environ)
        env.pop('THALA_M5_PAIR_SOURCE_URL', None)
        result = subprocess.check_output(['bash', '-c', f'''
source "{CTL}/m5-pair-run.sh"
thala_ctl_m5_pair_run_source_url owner/repo
'''], env=env, text=True)
        self.assertEqual(result.strip(), 'https://github.com/owner/repo.git')

    def test_pair_run_propagates_source_override_refusal(self):
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp, 'git-called')
            env = dict(os.environ, THALA_HOST_ROOT=tmp, THALA_M5_EVIDENCE_DIR=tmp,
                       THALA_M5_ENVELOPE_REMAINING='2', THALA_M5_THALA_RESERVE='1',
                       THALA_M5_CONTROL_RESERVE='1',
                       THALA_M5_PAIR_SOURCE_URL='https://example.invalid/repo.git')
            result = subprocess.run(['bash', '-c', f'''
source "{CTL}/common.sh"
source "{CTL}/m5-pair-run.sh"
thala_ctl_require() {{ :; }}
thala_ctl_exec_raw() {{
  printf '%s\\n' 'freeze={"a" * 64} rc_build_id={"b" * 64} trial_branch=trial inject_branch=inject evidence_branch=evidence installed_unix=1'
}}
thala_ctl_m5_pair_run_freeze() {{ printf '%s\\n' owner/repo '{"c" * 40}' full; }}
git() {{ touch "{marker}"; return 99; }}
thala_ctl_m5_pair_run --issue 1 --harness claude --model claude-haiku-5-5 --reviewer claude/claude-sonnet-5-5
'''], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
            self.assertIn('FAILED source 覆寫', result.stdout + result.stderr)
            self.assertNotIn(env['THALA_M5_PAIR_SOURCE_URL'], result.stdout + result.stderr)
            self.assertFalse(marker.exists())

    def record(self, root, passed=True):
        out, evidence = root / 'out', root / 'evidence'
        out.mkdir()
        evidence.mkdir()
        raw = dict(type='result', result='PASS' if passed else 'FAIL', num_turns=1,
                   usage=dict(input_tokens=12, output_tokens=3, cache_read_input_tokens=0, cache_creation_input_tokens=0))
        for name in ('events.jsonl', 'review.jsonl'):
            (out / name).write_text(json.dumps(raw) + '\n')
        (out / 'result.json').write_text(json.dumps(dict(harness_version='fixture', harness_exit=0,
            changed=True, mergeable=True, integration_gate_passed=passed, scratch_merged=passed,
            lines_changed=1, files_changed=1)))
        (out / 'review-result.json').write_text(json.dumps(dict(candidate_commit='a'*40,
            reviewed_commit='a'*40, started_unix=150, finished_unix=190, passed=passed)))
        result = subprocess.run(['bash', '-c', f'source "{CTL}/m5-pair-run.sh"; shift; thala_ctl_m5_pair_run_record "$@"', 'fixture', 'shift',
            str(out), str(evidence), 'control-group/pair.json', 'control-group/raw/owner#repo#9.direct-subagent.jsonl',
            'owner/repo', '9', '10', 'claude', 'builder', 'image', 'a'*40, '100', '200', '0', 'claude/reviewer', 'false'], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads((evidence / 'control-group/pair.json').read_text()), evidence

    def test_failed_control_result_is_preserved(self):
        with tempfile.TemporaryDirectory() as tmp:
            sample, _ = self.record(Path(tmp), False)
            self.assertFalse(sample['first_review_passed'])
            self.assertFalse(sample['integration_gate_passed'])
            self.assertIn('review', sample)

    def test_control_elapsed_includes_review(self):
        with tempfile.TemporaryDirectory() as tmp:
            sample, _ = self.record(Path(tmp))
            self.assertLessEqual(sample['review']['finished_unix'], sample['finished_unix'])
            self.assertLess(sample['started_unix'], sample['review']['started_unix'])

    def test_only_complete_control_sample_is_published(self):
        with tempfile.TemporaryDirectory() as tmp:
            sample, evidence = self.record(Path(tmp))
            self.assertFalse((evidence / 'control-group/pair.json.pending').exists())
            self.assertEqual(sample['review']['candidate_commit'], 'a'*40)
            import hashlib
            raw = Path(str(evidence) + '.private-raw') / 'owner#repo#9.review.jsonl'
            self.assertEqual(hashlib.sha256(raw.read_bytes()).hexdigest(), sample['review']['raw_usage_digest'])

    def test_private_raw_is_verified_without_publication(self):
        with tempfile.TemporaryDirectory() as tmp:
            _, evidence = self.record(Path(tmp))
            self.assertFalse((evidence / 'control-group/raw').exists())
            self.assertTrue(Path(str(evidence) + '.private-raw').is_dir())

    def test_pair_run_checks_remaining_shared_envelope(self):
        for values, code in [('10 5 6', 3), ('11 5 6', 0), ('18446744073709551616 0 0', 3)]:
            result = subprocess.run(['bash', '-c', f'source "{CTL}/m5-pair-run.sh"; thala_ctl_m5_pair_run_check_envelope {values}'], capture_output=True)
            self.assertEqual(result.returncode, code)

    def wrapper(self, evidence_subdir=None):
        import importlib.util
        import os
        import shutil
        import hashlib
        from unittest.mock import patch
        spec = importlib.util.spec_from_file_location('finalize', CTL / 'm5-finalize.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # evidence 目錄可以是 repo 內的子目錄；最後一層名稱會成為容器內的目錄名與 private raw 的前綴。
            source = root / 'source' / evidence_subdir if evidence_subdir else root / 'source'
            source.mkdir(parents=True)
            def git(*args):
                return subprocess.check_output(['git', '-C', str(source), *args], text=True).strip()
            git('init', '-qb', 'evidence')
            git('config', 'user.name', 'owner-fixture')
            git('config', 'user.email', 'owner@example.invalid')
            (source / 'signoffs.json').write_text('[]')
            (source / 'freeze.json').write_text(json.dumps({'trial_branch': 'fixture-trial'}))
            git('add', '.')
            git('commit', '-qm', 'owner-signoffs')
            owner_head = git('rev-parse', 'HEAD')
            (source / 'required-untracked.json').write_text('{}')
            private = Path(str(source) + '.private-raw')
            private.mkdir()
            (private / 'private.jsonl').write_text('private raw')
            host = root / 'host'
            (host / 'audit/egress').mkdir(parents=True)
            (host / 'audit/ops.jsonl').write_text('')
            remote = Path(tempfile.mkdtemp(prefix='m5-finalize.'))
            seen = []
            def fake(*args, **kwargs):
                if args[0] == 'git':
                    return subprocess.run(args, check=True, **kwargs)
                if args[0] == 'tar':
                    return subprocess.run(args, check=True, **kwargs)
                self.assertEqual(args[0], 'docker')
                # 正式容器的 /tmp 是 tmpfs，docker cp 無法寫入或讀出；wrapper 必須以 docker exec -i 串流 tar。
                self.assertNotEqual(args[1], 'cp', 'docker cp 不能用於容器 tmpfs')
                if args[1] == 'exec' and 'tar' in args:
                    return subprocess.run(list(args[args.index('tar'):]), check=True, **kwargs)
                if 'mktemp' in args:
                    return subprocess.CompletedProcess(args, 0, stdout=str(remote) + '\n')
                elif 'm5-finalize' in args:
                    index = args.index('m5-finalize')
                    # /releases/current 只放晉升的 thala-core；CLI 必須用 image PATH 上的 thala。
                    self.assertNotIn('/releases/current/thala ', ' '.join(args))
                    out, mode = Path(args[index+1]), args[index+2]
                    history = subprocess.check_output(['git', '-C', str(out), 'rev-parse', 'HEAD'], text=True).strip()
                    self.assertEqual(history, owner_head)
                    self.assertTrue((out / 'required-untracked.json').is_file())
                    self.assertTrue(Path(str(out) + '.private-raw/private.jsonl').is_file())
                    seen.append(mode)
                    if mode == '--finalize':
                        (out / 'report.md').write_text('report')
                        manifest = {str(f.relative_to(out)): hashlib.sha256(f.read_bytes()).hexdigest()
                            for f in out.rglob('*') if f.is_file() and '.git' not in f.relative_to(out).parts}
                        (out / 'manifest.json').write_text(json.dumps(manifest))
                elif 'rm' in args:
                    shutil.rmtree(remote)
                return subprocess.CompletedProcess(args, 0, stdout='')
            target = root / 'published'
            with patch.dict(os.environ, dict(THALA_M5_EVIDENCE_DIR=str(source), THALA_M5_FINAL_OUT=str(target), THALA_CONTAINER='fixture', THALA_HOST_ROOT=str(host))), patch.object(module, 'run', fake):
                module.main()
            self.assertEqual(seen, ['--evidence-draft', '--finalize'])
            module.verify(target)
            self.assertFalse((target / '.git').exists())
            self.assertFalse((target / 'private.jsonl').exists())

    def test_formal_finalize_preserves_signoff_history(self):
        self.wrapper()

    def test_formal_finalize_includes_required_untracked_files(self):
        self.wrapper()

    def test_formal_finalize_handles_special_evidence_directory_names(self):
        # 逗號、&、空白、方括號、反斜線都是合法目錄名；打包不得以檔名組 sed 樣式。
        self.wrapper(evidence_subdir='docs/m5,exit&v8 [x]\\y')

    def test_host_audit_manifest_streams_and_rejects_a_late_difference(self):
        import runpy
        import tracemalloc
        verify = runpy.run_path(str(CTL / 'm5-finalize.py'))['verify']
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            evidence = root / '紀錄'
            raw = bytes(range(256)) * 16384 + b'last'
            evidence.write_bytes(raw)
            (root / 'empty').touch()
            (root / 'alias').symlink_to(evidence)
            (root / '.git').mkdir()
            (root / '.git' / 'config').write_text('test')
            (root / 'manifest.json').write_text(json.dumps({
                '紀錄': hashlib.sha256(raw).hexdigest(), 'empty': hashlib.sha256(b'').hexdigest()
            }))
            tracemalloc.start()
            try:
                verify(root)
                self.assertLess(tracemalloc.get_traced_memory()[1], len(raw))
            finally:
                tracemalloc.stop()
            with evidence.open('r+b') as stream:
                stream.seek(-1, os.SEEK_END)
                stream.write(b'!')
            with self.assertRaisesRegex(ValueError, 'manifest readback mismatch'):
                verify(root)

    def append_audit(self, root):
        return subprocess.run(['bash', '-c', r"""
set -eu
source "$1"
thala_ctl_ops_receipt_or_defer() { printf '%s %s\n' "$1" "$2"; }
thala_ctl_is_direct() { return 1; }
thala_ctl_ops_hook advance-target
""", 'test', str(CTL / 'ops-log.sh')], env=dict(os.environ, THALA_HOST_ROOT=str(root)),
                              capture_output=True, timeout=10)

    def test_host_audit_blank_lines_and_universal_newlines(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'audit' / 'ops.jsonl'
            path.parent.mkdir()
            last = {'op_id': '4102444800000-7', 'at_unix_ms': 4102444800000, 'hash': '1' * 64}
            for newline in (b'\n', b'\r', b'\r\n'):
                prefix = (b'{}\n' * 20000 + ('\u3000' + json.dumps(last) + '\x1e').encode() + newline
                          + ' \t\u3000'.encode() + newline)
                path.write_bytes(prefix)
                result = self.append_audit(tmp)
                self.assertEqual(result.returncode, 0, result.stderr)
                raw = path.read_bytes()
                self.assertTrue(raw.startswith(prefix))
                record = json.loads(raw[len(prefix):])
                self.assertEqual(record['op_id'], '4102444800000-8')
                self.assertEqual(record['prev_hash'], last['hash'])
                self.assertEqual(result.stdout.decode(), f"{record['op_id']} {record['hash']}\n")
            path.write_bytes(b' \t')
            self.assertEqual(self.append_audit(tmp).returncode, 0)
            self.assertEqual(json.loads(path.read_bytes())['prev_hash'], '0' * 64)

    def test_host_audit_invalid_input_never_appends(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'audit' / 'ops.jsonl'
            path.parent.mkdir()
            for raw, error in ((b'{"hash":"x"}\n  ', '檔尾缺少換行'),
                               (b'{"hash":"x"}\n{}\n\n', '最後一行無法解析'),
                               (b'\xff\n' + b'{"hash":"x"}\n' * 20000, 'UnicodeDecodeError')):
                path.write_bytes(raw)
                result = self.append_audit(tmp)
                self.assertEqual(result.returncode, 4)
                self.assertIn(error.encode(), result.stderr)
                self.assertEqual(path.read_bytes(), raw)

    def test_ops_parser_preserves_control_flags(self):
        for flag in ('--evidence-draft', '--ops-stdin', '--force', '--accept-loss', '--reopen'):
            result = subprocess.run(['bash', '-c', f'source "{CTL}/ops-log.sh"; thala_ctl_ops_is_bool_flag {flag}'])
            self.assertEqual(result.returncode, 0)

    def test_upgrade_keeps_drain_until_subset_passes(self):
        # 凍結狀態只有明確回報 none 才略過 rc-subset（M4 的一般升級，F-DR4）；
        # 其他輸出（含無法判讀）一律必須跑，失敗就保留 Drain。
        for status, subset, code in [('unreadable', 3, 4), ('unreadable', 0, 0), ('none', 3, 0)]:
            with tempfile.TemporaryDirectory() as tmp:
                labels = json.dumps({'org.opencontainers.image.revision':'a'*40, 'thala.flavor':'prod',
                    'thala.daemon-protocol':'1','thala.monitor-wire':'1','thala.schema-range':'0..=6'})
                result = subprocess.run(['bash', '-c', f'''source "{CTL}/common.sh"
source "{CTL}/upgrade-image.sh"
THALA_HOST_ROOT='{tmp}' THALA_CONTAINER=fixture THALA_CTL=ctl
ctl() {{
 echo "$*" >> '{tmp}/calls'
 case "$*" in
  'exec trial freeze status') echo {status};;
  'exec drain --reason upgrade'*) echo opened=true;;
  'm5 rc-subset') return {subset};;
  *) echo OK;;
 esac
}}
docker() {{
 case "$*" in
  *thala.control-evidence*) echo m5-control-2;;
  *json*.Config.Labels*) echo '{labels}';;
  *installer-run*) echo fixture;;
  *Config.Image*) echo old;;
  run*'--entrypoint /opt/thala/bin/thala-daemon'*--build-info*) echo '{{"daemon_protocol":1,"monitor_wire":1,"schema_contract":{{"range":{{"readable_min":0,"readable_max":6,"writable_min":0,"writable_max":6}},"migration_target":6}}}}';;
  run*) echo '{{}}';;
  *) return 0;;
 esac
}}
thala_ctl_upgrade_image new
'''], capture_output=True, text=True)
                self.assertEqual(result.returncode, code, result.stdout + result.stderr)
                calls = Path(tmp, 'calls').read_text()
                if status == 'none':
                    self.assertNotIn('m5 rc-subset', calls)
                    self.assertIn('drain --reopen', calls)
                    self.assertIn('略過 rc-subset', result.stderr)
                    continue
                self.assertLess(calls.index('exec doctor --strict'), calls.index('m5 rc-subset'))
                self.assertEqual('drain --reopen' in calls, subset == 0)

    def test_maintenance_commands_have_explicit_classification(self):
        rows = json.loads((CTL.parents[2] / 'docs/runbook/m5-p13-command-map.json').read_text())
        mapping = {row['command']: row['kinds'] for row in rows}
        self.assertEqual(mapping['rollback-image'], ['manual_git_fix'])
        self.assertEqual(mapping['exec refresh'], ['manual_retry'])
        self.assertEqual(mapping['m5 finalize'], [])
        self.assertEqual(mapping['m5 rc-subset'], [])

    def test_rc_subset_details_pass_publish_scan(self):
        import importlib.util
        import os
        from unittest.mock import patch
        path = CTL.parents[2] / 'docker/tests/m5_fault_gate.py'
        spec = importlib.util.spec_from_file_location('fault_gate_p13', path)
        gate = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(gate)
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, {'THALA_M5_EXIT_DIR':tmp, 'THALA_CONTAINER':'fixture'}):
            command = gate._rc_recorded_command('F-SEC2', 'release', 'test', '')
            self.assertEqual(command[-1], 'rc-subset-details/sec2')
            self.assertNotIn(tmp, json.dumps(command))
            actual, _ = gate.rc_entry_command('F-SEC2', 'release', 'test')
            self.assertTrue(Path(actual[-1]).is_absolute())

    def test_pair_run_rejects_prefilled_quality(self):
        result = subprocess.run(['bash', '-c', f'''
source '{CTL}/m5-pair-run.sh'
thala_ctl_usage() {{ echo "$*"; exit 2; }}
thala_ctl_require() {{ echo TOO_LATE; exit 9; }}
thala_ctl_m5_pair_run --issue 1 --harness claude --model claude-haiku-5-5 --reviewer claude/claude-sonnet-5-5 --first-review-passed true
'''], capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn('預填', result.stdout)

if __name__ == '__main__':
    unittest.main()
