#!/usr/bin/env python3
"""Offline T0-06 input/ownership regressions, not a full rehearsal acceptance."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from m5_t0_evidence import (EvidenceError, FINAL_FILES, OWNER_EMAIL, SOURCE, control_files,
                            classify_approval_ops, configure_fixture_owner, exec_fixture, finalize_evidence, json_bytes, lane_signoffs, prepare_checkout,
                            require_shadow_converged, verify_finalized)


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="thala-m5-t0-evidence-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.pair = {"repo": "fixture/repo", "issue": "1"}
        self.freeze = {"freeze_digest": "a" * 64, "target_repo": "fixture/repo",
                       "base_commit": "b" * 40, "evidence_branch": "m5-evidence"}
        self.issues = [{"issue": self.pair}]
        self.report = {"freeze": self.freeze["freeze_digest"], "items": [{"item": self.pair}],
                       "lanes": [[{"signoff": "m5-t0-owner", "lane_id": "actual-lane"}, []]]}

    def classification_adapter(self, *, command="exec decide", after="未分類的營運動作：無"):
        host = self.root / "host"
        (host / "audit").mkdir(parents=True)
        action = {"op_id": "123-0", "command": command, "claim": "m5-t0-cohort-1",
                  "flag_names": ["--claim", "--question", "--answer"]}
        (host / "audit/ops.jsonl").write_text(json.dumps(action) + "\n")
        self.commands = []
        replies = iter(["OK thala 命令完成\n  123-0\tcommand=" + command
                        + "\tcandidates=final_approval\n", "classified", "OK thala 命令完成\n  " + after])
        def cli(*args):
            self.commands.append(args)
            return next(replies)
        return SimpleNamespace(runtime=SimpleNamespace(name="thala-m5-t0-unit-runtime", run_id="unit",
                               run_root=self.root, host_root=host), _verify=lambda: None, cli=cli)

    def test_r27_approval_uses_formal_classification_and_bound_signoff(self):
        adapter = self.classification_adapter()
        ops = adapter.runtime.host_root / "audit/ops.jsonl"
        before = ops.read_bytes()
        rows = classify_approval_ops(adapter)
        self.assertEqual(self.commands[1][2:6], ("--classify", "123-0", "--as", "final_approval"))
        self.assertEqual(rows[0]["subject_ref"], "123-0")
        self.assertEqual(rows[0]["subject"], "not_counted_classification")
        self.assertIn(rows[0]["signoff_id"], self.commands[1])
        self.assertIn(SOURCE, rows[0]["note"])
        self.assertEqual(ops.read_bytes(), before)

    def test_r27_unknown_op_is_never_reclassified_as_approval(self):
        with self.assertRaisesRegex(EvidenceError, "not a T0 workload approval"):
            classify_approval_ops(self.classification_adapter(command="exec unknown"))
        self.assertEqual(len(self.commands), 1)

    def test_r27_requires_clean_product_readback_after_classification(self):
        with self.assertRaisesRegex(EvidenceError, "left unresolved"):
            classify_approval_ops(self.classification_adapter(after="still pending\tcandidates=takeover"))

    def test_control_raw_matches_digest_and_last_result_usage(self):
        files = control_files(self.freeze, self.issues, self.report, image_id="sha256:fixture")
        raw = files["control-group/raw/fixture#repo#1.direct-subagent.jsonl"]
        sample = json.loads(files["control-group/fixture#repo#1.json"])
        self.assertEqual(sample["raw_usage_digest"], hashlib.sha256(raw).hexdigest())
        self.assertIn(SOURCE, sample["notes"])
        usage = json.loads(raw.splitlines()[-1])["usage"]
        for key in ("input_tokens", "output_tokens"):
            self.assertEqual(sample[key], usage[key])
        self.assertEqual(sample["cache_read_tokens"], usage["cache_read_input_tokens"])
        self.assertEqual(sample["cache_write_tokens"], usage["cache_creation_input_tokens"])
        self.assertEqual(files, control_files(self.freeze, self.issues, self.report, image_id="sha256:fixture"))

    def test_control_refuses_unknown_pair_and_empty_cohort(self):
        with self.assertRaises(EvidenceError):
            control_files(self.freeze, [], self.report, image_id="fixture")
        with self.assertRaises(EvidenceError):
            control_files(self.freeze, self.issues, {"items": []}, image_id="fixture")

    def test_signoffs_bind_actual_lane_and_reject_duplicate_identity(self):
        rows = lane_signoffs([], self.report)
        self.assertEqual(rows[0]["subject_ref"], "actual-lane")
        self.assertEqual(rows, lane_signoffs(rows, self.report))
        rows[0]["subject_ref"] = "another-lane"
        with self.assertRaises(EvidenceError):
            lane_signoffs(rows, self.report)

    def test_real_t0_inj01_fixture_signoff_is_rebound_to_product_fault_lane(self):
        fixture = Path(__file__).resolve().parent / "fixtures/m5-t0/signoffs.json"
        original = json.loads(fixture.read_bytes())
        scenario = next(row for row in original if row["signoff_id"] == "so-t0-fake-inj-01")
        self.assertEqual((scenario["subject"], scenario["subject_ref"]), ("lane_open", "INJ-01"))

        # This is the JSON shape emitted by the product cohort report after the formal
        # fault driver has opened its INJ-01 lane with the scenario signoff ID.
        raw_product_report = json.loads(json.dumps({
            "freeze": self.freeze["freeze_digest"],
            "items": [{"item": self.pair}],
            "lanes": [[{"signoff": "so-t0-fake-inj-01", "lane_id": "fault-lane-9"}, []]],
        }))
        bound = lane_signoffs(original, raw_product_report)
        actual = next(row for row in bound if row["signoff_id"] == "so-t0-fake-inj-01")
        self.assertEqual(actual["subject_ref"], "fault-lane-9")
        self.assertTrue(actual["note"].startswith(scenario["note"] + "; T0 lane binding="))
        self.assertEqual(bound, lane_signoffs(bound, raw_product_report))

        conflicting_fixture = json.loads(json.dumps(original))
        conflicting = next(row for row in conflicting_fixture
                           if row["signoff_id"] == "so-t0-fake-inj-01")
        conflicting["subject_ref"] = "INJ-02"
        with self.assertRaises(EvidenceError):
            lane_signoffs(conflicting_fixture, raw_product_report)

    def test_foreign_runtime_refused_before_docker(self):
        def forbidden():
            self.fail("foreign runtime must not reach Docker")
        adapter = SimpleNamespace(runtime=SimpleNamespace(name="foreign", run_id="unit"), _verify=forbidden)
        with self.assertRaises(EvidenceError):
            exec_fixture(adapter, "evidence-material", binary="fixture")

    def test_inspected_state_name_must_match_registered_volume(self):
        runtime = SimpleNamespace(name="thala-m5-t0-unit-runtime", run_id="unit",
                                  volumes={"state": "thala-m5-t0-unit-state"},
                                  inspect=lambda: {"Mounts": [{"Type": "volume", "Destination": "/state",
                                                              "Name": "foreign", "Source": "/foreign"}]})
        adapter = SimpleNamespace(runtime=runtime, _verify=lambda: None)
        with self.assertRaises(EvidenceError):
            exec_fixture(adapter, "evidence-material", binary="fixture")

    def test_owner_config_preserves_worker_deadline_and_refuses_symlink(self):
        config_dir = self.root / "config"
        config_dir.mkdir()
        saved = self.root / "daemon-fixture.json"
        for path in (config_dir / "daemon.json", saved):
            path.write_bytes(json_bytes({"repo_id": "fixture/repo", "shadow_result_deadline_secs": 21600}))
        runtime = SimpleNamespace(name="thala-m5-t0-unit-runtime", run_id="unit",
                                  run_root=self.root, config_dir=config_dir)
        adapter = SimpleNamespace(runtime=runtime, _verify=lambda: None, _scenario_ready=True,
                                  _fixture_config_file=saved)
        configure_fixture_owner(adapter)
        for path in (config_dir / "daemon.json", saved):
            value = json.loads(path.read_bytes())
            self.assertEqual(value["owner_git_identities"], [OWNER_EMAIL])
            self.assertEqual(value["shadow_result_deadline_secs"], 21600)
            self.assertEqual(value["repo_id"], "fixture/repo")
        saved.unlink()
        saved.symlink_to(config_dir / "daemon.json")
        with self.assertRaises(EvidenceError):
            configure_fixture_owner(adapter)

    def test_shadow_convergence_requires_product_readback(self):
        require_shadow_converged({"shadow": [{"pending_results": 0}]})
        for rows in (None, [], [{}], [{"pending_results": False}], [{"pending_results": 1}]):
            with self.assertRaises(EvidenceError):
                require_shadow_converged({"shadow": rows})

    def test_evidence_checkout_keeps_frozen_base_and_fixture_owner_commit(self):
        repo = self.root / "fixture-repo"
        repo.mkdir()
        env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": str(self.root),
               "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
               "GIT_AUTHOR_NAME": "fixture", "GIT_COMMITTER_NAME": "fixture",
               "GIT_AUTHOR_EMAIL": "fixture@example.invalid", "GIT_COMMITTER_EMAIL": "fixture@example.invalid"}
        def git(*args):
            return subprocess.check_output(["git", "-C", str(repo), *args], env=env, stderr=subprocess.PIPE).decode().strip()
        git("init", "-b", "m5-trial")
        git("commit", "--allow-empty", "-m", "fixture base")
        self.freeze["base_commit"] = git("rev-parse", "HEAD")
        config = self.root / "host/config"
        bundle = config / "m5-exit"
        bundle.mkdir(parents=True)
        fixture_signoffs = json.loads((Path(__file__).resolve().parent
                                       / "fixtures/m5-t0/signoffs.json").read_bytes())
        for name, value in {"freeze.json": self.freeze, "price-table.json": {},
                            "issues.json": self.issues, "signoffs.json": fixture_signoffs}.items():
            (bundle / name).write_bytes(json_bytes(value))
        runtime = SimpleNamespace(name="thala-m5-t0-unit-runtime", run_id="unit", config_dir=config,
                                  run_root=self.root, image_id="sha256:fixture", source_tree="c" * 40,
                                  docker_env=env, temporary_environment=lambda: {})
        adapter = SimpleNamespace(runtime=runtime, _verify=lambda: None)
        raw = {"source": SOURCE, "freeze": self.freeze["freeze_digest"], "host_events": []}
        report = dict(self.report)
        report["lanes"] = [[{"signoff": "so-t0-fake-inj-01", "lane_id": "fault-lane-9"}, []]]
        approval = {"signoff_id": "so-t0-approval-123-0", "subject": "not_counted_classification",
                    "subject_ref": "123-0", "note": SOURCE, "signed_date": "2026-11-14"}
        checkout = prepare_checkout(adapter, report, raw=raw, approval_signoffs=[approval])
        head = subprocess.check_output(["git", "-C", str(checkout), "log", "-1", "--format=%ae %P"], env=env).decode().strip()
        self.assertEqual(head, OWNER_EMAIL + " " + self.freeze["base_commit"])
        branch = subprocess.check_output(["git", "-C", str(checkout), "branch", "--show-current"], env=env).decode().strip()
        self.assertEqual(branch, "m5-evidence")
        out = checkout / "docs/m5-exit"
        self.assertFalse(any((out / name).exists() for name in FINAL_FILES))
        self.assertFalse((out / "egress/summary.json").exists())
        self.assertFalse((out / "uid-recheck.json").exists())
        checkout_signoffs = json.loads((out / "signoffs.json").read_bytes())
        self.assertIn(approval, checkout_signoffs)
        inj01 = next(row for row in checkout_signoffs if row["signoff_id"] == "so-t0-fake-inj-01")
        self.assertEqual(inj01["subject_ref"], "fault-lane-9")
        self.assertIn("T0 lane binding=fault-lane-9", inj01["note"])
        with self.assertRaises(EvidenceError):
            prepare_checkout(adapter, report, raw=raw)

    def final_files(self):
        # Unit-only artifact to exercise digest verification, never claimed as product output.
        values = {"report.json": json_bytes({"finalizable": True, "blockers": []}),
                  "report.md": b"unit artifact\n", "follow-up-issues.json": b"[]\n"}
        for name, data in values.items():
            (self.root / name).write_bytes(data)
        (self.root / "manifest.json").write_bytes(json_bytes({name: hashlib.sha256(data).hexdigest()
                                                            for name, data in values.items()}))

    def test_manifest_detects_corruption_and_path_escape(self):
        self.final_files()
        self.assertTrue(verify_finalized(self.root)["finalizable"])
        (self.root / "report.md").write_bytes(b"modified")
        with self.assertRaisesRegex(EvidenceError, "digest mismatch"):
            verify_finalized(self.root)
        manifest = json.loads((self.root / "manifest.json").read_bytes())
        manifest = {"../escape": "a" * 64, **manifest}
        (self.root / "manifest.json").write_bytes(json_bytes(manifest))
        with self.assertRaises(EvidenceError):
            verify_finalized(self.root)

    def test_manifest_rejects_missing_outputs_and_symlinks(self):
        with self.assertRaises(EvidenceError):
            verify_finalized(self.root)
        self.final_files()
        (self.root / "report.md").rename(self.root / "other.md")
        (self.root / "report.md").symlink_to("other.md")
        with self.assertRaises(EvidenceError):
            verify_finalized(self.root)

    def test_product_refusal_is_preserved_without_synthetic_final_files(self):
        checkout = self.root / "checkout"
        out = checkout / "docs/m5-exit"
        out.mkdir(parents=True)
        host = self.root / "host"
        (host / "audit").mkdir(parents=True)
        (host / "audit/ops.jsonl").write_bytes(b"fixture audit bytes\n")
        runtime = SimpleNamespace(name="thala-m5-t0-unit-runtime", run_id="unit",
                                  run_root=self.root, host_root=host)
        commands = []
        copies = []
        def cli(*args):
            commands.append(args)
            if "--cohort" in args:
                return json.dumps({"shadow": [{"pending_results": 0}]})
            if "--evidence-draft" in args:
                return "缺口 (q)：pi/gemini-4-argon 無可用 Clean 探針的 job"
            raise EvidenceError("REFUSED\n(q) F-ISO8 missing\n(m) Bypassed")
        adapter = SimpleNamespace(runtime=runtime, _verify=lambda: None, cli=cli,
                                  _docker=lambda *args: copies.append(args))
        with patch("m5_t0_evidence.classify_approval_ops", return_value=[]), \
                patch("m5_t0_evidence.exec_fixture", side_effect=[{"source": SOURCE}, {"witness_findings": []}]), \
                patch("m5_t0_evidence.prepare_checkout", return_value=checkout):
            with self.assertRaisesRegex(EvidenceError, "REFUSED"):
                finalize_evidence(adapter, fixture_binary="fixture")
        self.assertEqual([args[1] for args in commands], ["--cohort", "--evidence-draft", "--finalize"])
        self.assertIn("(q) F-ISO8", (self.root / "finalize-refused.txt").read_text())
        self.assertEqual(copies[-1][0], "cp")
        self.assertTrue(copies[-1][1].startswith(runtime.name + ":"))
        self.assertFalse(any((out / name).exists() for name in FINAL_FILES))


if __name__ == "__main__":
    unittest.main()
