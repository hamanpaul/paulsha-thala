#!/usr/bin/env python3
"""T0-12 byte oracle, immutable snapshot, formal RC and failure preservation regressions."""
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import m5_t0_report as report
from m5_t0_evidence import EvidenceError
from m5_t0_upgrade import T0_RC_FIXTURES, build_id


FAKE_CLI = r'''#!/usr/bin/env python3
import hashlib,json,pathlib,sys
root=pathlib.Path.cwd(); args=sys.argv[1:]; mode=(pathlib.Path(__file__).parent/'mode').read_text()
value={'items':[{'outcome':'closed'}]*3,'shadow':[{'pending_results':0}]}
if '--cohort' in args:
    if '--format' in args and args[args.index('--format')+1]=='text': print('T0 原始文字')
    else: print(json.dumps(value))
    if mode=='raw-difference' and root.name=='second': print(' ')
elif '--finalize' in args:
    if mode=='refused': print('REFUSED\n(r) last_build_rc_subset_not_passed',file=sys.stderr); sys.exit(3)
    out=pathlib.Path(args[args.index('--out')+1])
    (out/'report.json').write_text(json.dumps({'finalizable':True,'blockers':[]}))
    (out/'report.md').write_bytes(b'raw\r\n' if mode=='final-difference' and root.name=='second' else b'raw\n')
    (out/'follow-up-issues.json').write_bytes(b'[]\n')
    files={p.relative_to(out).as_posix():hashlib.sha256(p.read_bytes()).hexdigest() for p in out.rglob('*') if p.is_file() and p.name!='manifest.json'}
    (out/'manifest.json').write_text(json.dumps(files,sort_keys=True))
    if mode=='mutate-db': (root/'state.db').write_bytes(b'mutated')
'''


class ReportRegressions(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="thala-m5-t0-report-reg-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.binary = self.root / "fake-thala"
        self.binary.write_text(FAKE_CLI)
        self.binary.chmod(0o700)
        (self.root / "mode").write_text("stable")

    def seed(self):
        root = self.root / "thala-m5-t0-snapshot"
        seed = root / "seed"
        out = seed / "evidence/docs/m5-exit"
        out.mkdir(parents=True)
        for repo in (seed / "repo", seed / "evidence"):
            (repo / ".git").mkdir(parents=True, exist_ok=True)
        (seed / "state.db").write_bytes(b"original immutable snapshot")
        report.save(seed / "daemon.json", {"paths": {"state_db": "unused"}, "repo_dir": "unused"})
        (seed / "ops.jsonl").write_bytes(b'{}\n')
        report.save(seed / "cohort-claim.json", {})
        report.save(seed / "original-price.json", {})
        report.save(out / "price-table.json", {})
        report.save(out / "freeze.json", {"regression_window_secs": 0})
        report.save(out / "signoffs.json", [])
        return root

    def suite(self, mode="stable"):
        (self.root / "mode").write_text(mode)
        with patch.object(report.time, "sleep"):
            return report.snapshot_suite(self.seed(), str(self.binary))

    def test_same_snapshot_produces_raw_equal_cohorts_and_new_final_directories(self):
        result = self.suite()
        self.assertTrue(result["passed"], result)
        self.assertTrue(result["seed_unchanged"])
        self.assertEqual(set(result["cohort"]), {"json", "text"})
        self.assertTrue(report.FINAL_FILES.issubset(result["finalized"]["files"]))
        root = self.root / "thala-m5-t0-snapshot"
        self.assertFalse((root / "seed/evidence/docs/m5-exit/report.json").exists())
        self.assertTrue((root / "first/evidence/docs/m5-exit/report.json").is_file())
        self.assertTrue((root / "second/evidence/docs/m5-exit/report.json").is_file())

    def test_raw_difference_is_not_parsed_or_masked_and_both_outputs_are_preserved(self):
        result = self.suite("raw-difference")
        self.assertFalse(result["passed"])
        self.assertFalse(result["cohort"]["json"]["equal"])
        self.assertIn("first_difference_offset", result["cohort"]["json"])
        self.assertFalse(result["cohort"]["text"]["equal"])

    def test_final_newline_difference_also_changes_manifest_and_fails(self):
        result = self.suite("final-difference")
        self.assertFalse(result["passed"])
        files = result["finalized"]["files"]
        self.assertFalse(files["report.md"]["equal"])
        self.assertFalse(files["manifest.json"]["equal"])
        self.assertTrue(result["cohort"]["json"]["equal"])

    def test_snapshot_database_mutation_fails(self):
        result = self.suite("mutate-db")
        self.assertFalse(result["passed"])
        self.assertIn("changed the converged snapshot DB", result["error"])

    def test_formal_refusal_cannot_count_as_determinism_pass(self):
        result = self.suite("refused")
        self.assertFalse(result["passed"])
        self.assertIn("(r)", result["error"])
        saved = report.read(self.root / "thala-m5-t0-snapshot/result.json")
        self.assertFalse(saved["passed"])

    def test_existing_case_directory_is_never_reused(self):
        root = self.seed()
        (root / "first").mkdir()
        result = report.snapshot_suite(root, str(self.binary))
        self.assertFalse(result["passed"])
        self.assertIn("FileExistsError", result["error"])

    def test_byte_oracle_preserves_unicode_encoding_key_order_and_whitespace(self):
        a, b = self.root / "a", self.root / "b"
        for first, second in [(b'{"a":1,"b":2}', b'{"b":2,"a":1}'),
                              (b'{}\n', b'{}\r\n'), ('真'.encode(), b'"\\u771f"')]:
            with self.subTest(first=first):
                a.write_bytes(first); b.write_bytes(second)
                self.assertFalse(report.compare_bytes(a, b)["equal"])

    def test_manifest_digest_corruption_cannot_be_hidden_by_matching_corrupt_bytes(self):
        self.suite()
        first = self.root / "thala-m5-t0-snapshot/first/evidence/docs/m5-exit"
        (first / "report.md").write_bytes(b"corruption")
        with self.assertRaises(EvidenceError):
            report.compare_finalized(first, first)

    def rc_runtime(self):
        r = SimpleNamespace(run_id="report-reg", name="thala-m5-t0-report-reg-runtime",
            source_tree="a" * 40, image_id="sha256:" + "b" * 64, run_root=self.root,
            docker="docker", docker_env={"PATH": os.environ.get("PATH", os.defpath)},
            config_dir=self.root / "config", host_root=self.root / "host",
            volumes={key: "thala-m5-t0-report-reg-" + key for key in ("state", "git", "claim", "releases")},
            temporary_environment=lambda: {"HOME": str(self.root / "home"),
                                         "THALA_CONTAINER": "thala-m5-t0-report-reg-runtime"})
        r._docker = Mock(return_value="raw image")
        r._require = lambda result, _: result
        r._json_one = lambda result, _: {"Id": "sha256:" + "c" * 64, "Config": {"Labels": {
            "thala.flavor": "ci-release", "org.opencontainers.image.revision": r.source_tree}}}
        report.save(r.config_dir / "m5-exit/freeze.json", {"rc_build_id": build_id(r.source_tree),
                     "rc_subset_fixtures": T0_RC_FIXTURES})
        return r

    def test_formal_rc_is_for_this_build_and_real_entry_only(self):
        r = self.rc_runtime()
        a = SimpleNamespace(runtime=r, _verify=Mock(), _guard_dir=lambda: str(self.root / "guard"))
        def execute(argv, **kwargs):
            self.assertEqual(argv[-3:], ["--rc-subset", "--build", build_id(r.source_tree)])
            self.assertNotIn("--case", argv)
            self.assertEqual(kwargs["env"]["THALA_CONTAINER"], r.name)
            self.assertNotIn("THALA_M5_RC_SCENARIO", kwargs["env"])
            self.assertEqual(json.loads(kwargs["env"]["THALA_M5_T0_VOLUME_MAP"])["thala-state"], r.volumes["state"])
            report.save(self.root / "rc-evidence/rc-subset" / (build_id(r.source_tree) + ".json"),
                        {"build": build_id(r.source_tree), "passed": True})
            return subprocess.CompletedProcess(argv, 0, b"PASS", b"")
        with patch.object(report.subprocess, "run", side_effect=execute):
            path = report.run_rc_subset(a, release_image="release")
        self.assertEqual(path, self.root / "rc-evidence/rc-subset")
        with patch.object(report.subprocess, "run") as command, self.assertRaises(FileExistsError):
            report.run_rc_subset(a, release_image="release")
        command.assert_not_called()

    def test_formal_rc_refuses_inherited_scenario_even_empty(self):
        a = SimpleNamespace(runtime=self.rc_runtime(), _verify=Mock())
        with patch.dict(os.environ, THALA_M5_RC_SCENARIO=""), self.assertRaises(report.ReportError):
            report.run_rc_subset(a, release_image="release")
        a.runtime._docker.assert_not_called()

    def test_rc_record_cannot_be_borrowed_from_another_build(self):
        r = self.rc_runtime()
        r._json_one = lambda *_: {"Config": {"Labels": {"thala.flavor": "ci-release",
                                          "org.opencontainers.image.revision": "f" * 40}}}
        with self.assertRaisesRegex(report.ReportError, "source tree"):
            report.run_rc_subset(SimpleNamespace(runtime=r, _verify=Mock()), release_image="release")
        self.assertFalse((self.root / "rc-evidence").exists())

    def test_rc_override_is_given_to_generator_before_digest_and_install(self):
        from m5_t0_adapter import RuntimeAdapter
        r = SimpleNamespace(run_root=self.root, host_root=self.root / "host", config_dir=self.root / "config",
                            name="thala-m5-t0-report-reg-runtime")
        a = RuntimeAdapter(r, thala_ctl="/bin/true")
        a.initialize_j2_environment = Mock(return_value={"base_commit": "b" * 40})
        a._verify_fixture_gates = Mock(return_value={})
        stamp = "20261114T000000Z"
        generated = {name: {} for name in ("freeze.json", "price-table.json", "issues.json", "signoffs.json",
                                           "preflight-" + stamp + ".json", "fake-bundle.json")}
        def generate(*args, input_bytes):
            self.assertEqual(json.loads(input_bytes)["freeze"]["rc_subset_fixtures"], T0_RC_FIXTURES)
            return json.dumps(generated).encode()
        a._docker = Mock(side_effect=generate)
        a.cli = Mock(return_value="freeze=abc")
        original = (report.HERE / "fixtures/m5-t0/freeze-template.json").read_bytes()
        a.install_fake_freeze(source_tree="a" * 40, stamp=stamp, parallel_window_secs=120,
                              rc_subset_fixtures=T0_RC_FIXTURES)
        self.assertEqual(original, (report.HERE / "fixtures/m5-t0/freeze-template.json").read_bytes())
        a.cli.assert_any_call("trial", "freeze", "install", "--file", "/etc/thala/m5-exit/freeze.json")

    def test_bad_rc_override_rejected_before_initializing_j2(self):
        from m5_t0_adapter import RuntimeAdapter, AdapterError
        a = RuntimeAdapter(SimpleNamespace(run_root=self.root, host_root=self.root / "host"), thala_ctl="/bin/true")
        a.initialize_j2_environment = Mock()
        for fixtures in ([], ["F-SEC2", "F-SEC2"], ["../foreign"]):
            with self.subTest(fixtures=fixtures), self.assertRaises(AdapterError):
                a.install_fake_freeze(source_tree="a" * 40, stamp="20261114T000000Z", rc_subset_fixtures=fixtures)
        a.initialize_j2_environment.assert_not_called()

    def test_snapshot_execution_failure_still_exports_original_error(self):
        data = json.dumps({"passed": False, "error": "specific raw difference"}).encode()
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as archive:
            entry = tarfile.TarInfo("result.json"); entry.size = len(data)
            archive.addfile(entry, io.BytesIO(data))
        a = SimpleNamespace(runtime=SimpleNamespace(run_id="reg", name="thala-m5-t0-reg-runtime", run_root=self.root),
                            _docker=Mock(side_effect=[RuntimeError("exit 1"), buf.getvalue()]))
        result = report.run_snapshot_suite(a)
        self.assertFalse(result["passed"])
        self.assertEqual(result["error"], "specific raw difference")
        self.assertIn("exit 1", result["execution_error"])
        self.assertEqual((self.root / "report-snapshot.tar.gz").read_bytes(), buf.getvalue())


if __name__ == "__main__":
    unittest.main()
