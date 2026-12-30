#!/usr/bin/env python3
"""WP18 F-SEC2 offline regressions; no Docker daemon is used."""

import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "docker" / "tests" / "m5_sec2.py"
CODEX_RC = ROOT / "docker" / "tests" / "m5_codex_rc.py"
M5_SH = ROOT / "docker" / "tests" / "m5.sh"
FAULT_GATE = ROOT / "docker" / "tests" / "m5_fault_gate.py"
BASELINE = ROOT / "docker" / "tests" / "fixtures" / "m5-rc" / "sec2-baseline.json"
COMMON = ROOT / "scripts" / "container" / "thala-ctl.d" / "common.sh"
M5_CTL_SCRIPT = ROOT / "scripts" / "container" / "thala-ctl.d" / "m5.sh"
FIXTURE = "F-SEC2 m5_sec2_container_security_unchanged_cap_drop_no_new_privileges_no_docker_sock"

spec = importlib.util.spec_from_file_location("m5_sec2", SCRIPT)
m5_sec2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m5_sec2)

codex_spec = importlib.util.spec_from_file_location("m5_codex_rc", CODEX_RC)
m5_codex_rc = importlib.util.module_from_spec(codex_spec)
codex_spec.loader.exec_module(m5_codex_rc)


class SchemaFallbackRegressions(unittest.TestCase):
    def test_shell_schema_checks_fallback(self):
        source = (ROOT / "docker/tests/wp4a1-deferred.sh").read_text()
        blocks = re.findall(r"try:\n    target\s*=.*?assert db\.execute\([^\n]*schema_compat ORDER BY version[^\n]*", source, re.S)
        self.assertEqual(len(blocks), 3)
        with tempfile.TemporaryDirectory() as directory, sqlite3.connect(":memory:") as db:
            db.execute("CREATE TABLE schema_compat (version INTEGER, min_reader INTEGER, min_writer INTEGER)")
            db.executemany("INSERT INTO schema_compat VALUES (?, ?, ?)", [(5, 5, 5), (6, 6, 6)])
            db.execute("PRAGMA user_version=6")
            manifest = Path(directory) / "manifest.json"
            for block in blocks:
                block = block.replace('/opt/thala/builtin-release/manifest.json', str(manifest))
                for contents in ('{"schema_version": 6}', '{"schema_version": "bad"}'):
                    manifest.write_text(contents)
                    with contextlib.redirect_stdout(io.StringIO()):
                        exec(block, {"db": db, "json": json, "pathlib": __import__("pathlib")})
                manifest.write_text('{"schema_version": 7}')
                with self.assertRaises(AssertionError):
                    exec(block, {"db": db, "json": json, "pathlib": __import__("pathlib")})

    def test_daemon_build_info_fallback(self):
        spec = importlib.util.spec_from_file_location("core_init", ROOT / "docker/tests/wp4a2-core-init.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory:
            daemon = Path(directory) / "daemon"
            daemon.write_text("#!/bin/sh\necho '{\"schema_contract\":{\"migration_target\":7}}'\n")
            daemon.chmod(0o700)
            self.assertEqual(module.daemon_target(daemon), 7)
            daemon.unlink()
            with contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertIsNone(module.daemon_target(daemon))
            self.assertIn("一致性", output.getvalue())

    def test_manifest_target_and_fallback(self):
        spec = importlib.util.spec_from_file_location("wp14_schema", ROOT / "docker/tests/wp14.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory, sqlite3.connect(":memory:") as db:
            manifest = Path(directory) / "manifest.json"
            db.execute("CREATE TABLE schema_compat (version INTEGER, min_reader INTEGER, min_writer INTEGER)")
            db.executemany("INSERT INTO schema_compat VALUES (?, ?, ?)", [(5, 5, 5), (6, 6, 6)])
            db.execute("PRAGMA user_version=6")
            manifest.write_text('{"schema_version": 6}')
            module.assert_schema(db, manifest)
            manifest.write_text('{"schema_version": 7}')
            with self.assertRaises(AssertionError):
                module.assert_schema(db, manifest)
            for content in (None, '{"schema_version": "6"}', '{'):
                if content is None:
                    manifest.unlink()
                else:
                    manifest.write_text(content)
                with contextlib.redirect_stdout(io.StringIO()) as output:
                    module.assert_schema(db, manifest)
                self.assertIn("一致性", output.getvalue())
            db.execute("DELETE FROM schema_compat WHERE version=5")
            with self.assertRaises(AssertionError):
                module.assert_schema(db, manifest)


class GenerateDefaultConfigForgeRegressions(unittest.TestCase):
    def run_generator(self, output, *flags):
        return subprocess.run(
            ["python3", "-I", str(ROOT / "docker" / "generate-default-config.py"),
             str(ROOT / "crates" / "thala-daemon" / "harness"), str(output), *flags],
            capture_output=True, text=True, check=False, timeout=30)

    def test_m5_wp18_generate_config_forge_only_when_flag_given(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(
                output, "--forge-repo", "owner/repo", "--forge-repo", "owner/repo")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(config["forge"], {
                "repo_slug": "owner/repo",
                "token_file": "forge/token",
                "hourly_request_limit": 20,
                "periodic_secs": 3600,
            })

            custom_output = Path(temp_dir) / "custom-daemon.json"
            custom = self.run_generator(
                custom_output, "--forge-repo", "owner/repo",
                "--forge-hourly-limit", "7", "--forge-periodic-secs", "900")
            self.assertEqual(custom.returncode, 0, custom.stdout + custom.stderr)
            custom_config = json.loads(custom_output.read_text(encoding="utf-8"))
            self.assertEqual(custom_config["forge"]["hourly_request_limit"], 7)
            self.assertEqual(custom_config["forge"]["periodic_secs"], 900)

    def test_b0tier_default_capability_tiers_derive_from_scheduling_json(self):
        policy = json.loads((ROOT / "config" / "scheduling.json").read_text(encoding="utf-8"))
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            tiers = json.loads(output.read_text(encoding="utf-8"))["capability_tiers"]
        self.assertEqual(tiers["revision"], policy["revision"])
        self.assertEqual(
            [(e["agent_model"], e["tier"], e["evidence_source"], e["evidence_revision"])
             for e in tiers["entries"]],
            [(m["agent_model"], m["tier"], m["evidence_source"], m["evidence_revision"])
             for m in policy["models"]])

    def test_b0tier_scheduling_policy_flag_changes_default_tiers(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            policy = Path(temp_dir) / "scheduling.json"
            policy.write_text(json.dumps({"revision": "synthetic-r9", "models": [{
                "agent_model": {"harness": "claude", "model": "claude-haiku-5-5"},
                "tier": "tier2", "evidence_source": "owner_assignment",
                "evidence_revision": "synthetic-e1", "personas": ["builder"]}]}), encoding="utf-8")
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output, "--scheduling-policy", str(policy))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            tiers = json.loads(output.read_text(encoding="utf-8"))["capability_tiers"]
        self.assertEqual(tiers, {"revision": "synthetic-r9", "entries": [{
            "agent_model": {"harness": "claude", "model": "claude-haiku-5-5"},
            "tier": "tier2", "evidence_source": "owner_assignment",
            "evidence_revision": "synthetic-e1"}]})

    def test_b0tier_measurement_input_overrides_capability_tiers_with_frozen_tier_set(self):
        frozen = {"revision": "synthetic-frozen", "entries": [{
            "agent_model": {"harness": "claude", "model": "claude-haiku-5-5"},
            "tier": "tier1", "evidence_source": "owner_assignment",
            "evidence_revision": "synthetic-frozen"}]}
        with tempfile.TemporaryDirectory() as temp_dir:
            data = Path(temp_dir) / "input.json"
            data.write_text(json.dumps({"schema_version": 1, "tier_set": frozen, "required_routes": [
                {"harness": "claude", "model": "claude-haiku-5-5"}]}), encoding="utf-8")
            policy = Path(temp_dir) / "policy.json"
            policy.write_text(json.dumps({"api_profiles": [], "api_budget_limits": []}), encoding="utf-8")
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(
                output, "--measurement-input", str(data), "--measurement-policy", str(policy))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(config["capability_tiers"], frozen)

    def test_m5_wp18_generate_config_forge_rejects_bad_slug(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output, "--forge-repo", "owner/repo/extra")
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            self.assertIn("invalid forge repo slug", result.stderr)
            self.assertFalse(output.exists())

    def test_m5_wp18_generate_config_without_flags_unchanged(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                hashlib.sha256(output.read_bytes()).hexdigest(),
                # 納入 agy 額度與限流 markers 及 paths.program_root 後的無旗標基準；A3-1 再加入 judgment_uid、judgment_proxy_uid；harness 表對齊正式設定（claude-opus-5-5、codex 模型階梯、mai-code-2、launch_argv）。
                # capability_tiers 由 config/scheduling.json 推導，含策略 revision。
                # b0auth-a：codex、claude 新增 auth_required markers。
                # a3harnesscfg-b：codex config_files 涵蓋 local。
                # agy 403 與 copilot 停用訊息的分類已調整。
                # gate_timeout_secs 依 owner 核准調整為 7200 秒。
                "4dc7adfa862f592d28fb1915e7c1d820be4bbd0bebe2c919c9dab411a08b06d0",
            )
            self.assertIsNone(json.loads(output.read_text(encoding="utf-8"))["forge"])

    def write_allowlist(self, temp_dir, value):
        path = Path(temp_dir) / "allowlist.json"
        path.write_text(json.dumps(value), encoding="utf-8")
        return path

    def test_m5_wp18_generate_config_egress_allowlist_from_file(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            sample = {"codex": ["a.example", "b.example"], "pi": ["c.example"]}
            allowlist = self.write_allowlist(temp_dir, sample)
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output, "--egress-allowlist", str(allowlist))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(config["egress_allowlist"], sample)

    def test_m5_wp18_generate_config_egress_allowlist_rejects_unknown_harness_or_bad_host(self):
        bad_inputs = [
            {"unknown": ["a.example"]},
            {"codex": []},
            {"codex": "a.example"},
            {"codex": ["A.example"]},
            {"codex": ["*.example"]},
            {"codex": ["a.example/path"]},
            {"codex": ["a.example:443"]},
            {"codex": [""]},
            {"codex": [1]},
            [],
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            for index, value in enumerate(bad_inputs):
                output = Path(temp_dir) / f"daemon-{index}.json"
                allowlist = self.write_allowlist(temp_dir, value)
                result = self.run_generator(output, "--egress-allowlist", str(allowlist))
                self.assertEqual(result.returncode, 2, f"{value!r}: {result.stdout}{result.stderr}")
                self.assertIn("egress allowlist", result.stderr)
                self.assertFalse(output.exists(), repr(value))
            broken = Path(temp_dir) / "broken.json"
            broken.write_text("{", encoding="utf-8")
            output = Path(temp_dir) / "daemon-broken.json"
            result = self.run_generator(output, "--egress-allowlist", str(broken))
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            missing = self.run_generator(output, "--egress-allowlist", str(Path(temp_dir) / "none.json"))
            self.assertEqual(missing.returncode, 2, missing.stdout + missing.stderr)
            self.assertFalse(output.exists())

    def test_m5_wp18_generate_config_without_allowlist_unchanged(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertNotIn("egress_allowlist", json.loads(output.read_text(encoding="utf-8")))


    def test_m5_wp18_generate_config_t1_fields_only_when_flags_given(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            base = Path(temp_dir) / "base.json"
            self.assertEqual(self.run_generator(base).returncode, 0)
            base_config = json.loads(base.read_text(encoding="utf-8"))
            for key in ("concurrency_limits", "owner_git_identities"):
                self.assertNotIn(key, base_config)
            self.assertEqual(base_config["repo_id"], "")
            limits = Path(temp_dir) / "limits.json"
            limits.write_text(json.dumps({
                "global": 3, "default_per_subscription": 3,
                "per_subscription": {"codex": 2}, "per_provider": {"google_vertex": 2},
            }), encoding="utf-8")
            output = Path(temp_dir) / "t1.json"
            result = self.run_generator(
                output, "--concurrency-limits", str(limits),
                "--owner-git-identity", "a@example.invalid",
                "--owner-git-identity", "b@example.invalid",
                "--repo-id", "repo-1")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(config["concurrency_limits"]["global"], 3)
            self.assertEqual(config["owner_git_identities"],
                             ["a@example.invalid", "b@example.invalid"])
            self.assertEqual(config["repo_id"], "repo-1")
            self.assertNotIn("price_table_path", config)

    def test_repo_id_components(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "config.json"
            for value in ("owner/repo", "repo-1"):
                result = self.run_generator(output, "--repo-id", value)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(output.read_text())["repo_id"], value)
            for value in ("a/b/c", "/a", "a/", "../b", "a b", ".", "..", "a/."):
                result = self.run_generator(output, "--repo-id", value)
                self.assertNotEqual(result.returncode, 0, value)
                self.assertIn("invalid --repo-id", result.stderr)

    def test_m5_wp18_generate_config_t1_flags_reject_bad_input(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "x.json"
            bad_cases = {
                "zero": {"global": 0, "default_per_subscription": 1},
                "unknown": {"global": 1, "default_per_subscription": 1, "x": 1},
                "missing": {"global": 1},
                "boolean": {"global": True, "default_per_subscription": 1},
            }
            for name, value in bad_cases.items():
                path = Path(temp_dir) / f"{name}.json"
                path.write_text(json.dumps(value), encoding="utf-8")
                result = self.run_generator(output, "--concurrency-limits", str(path))
                self.assertNotEqual(result.returncode, 0, name)
            notjson = Path(temp_dir) / "n.json"
            notjson.write_text("[", encoding="utf-8")
            self.assertNotEqual(
                self.run_generator(output, "--concurrency-limits", str(notjson)).returncode, 0)
            for flags in (["--owner-git-identity", "no-at-sign"],
                          ["--owner-git-identity", ""],
                          ["--repo-id", "bad id"]):
                self.assertNotEqual(self.run_generator(output, *flags).returncode, 0, flags)

    def test_m5_wp18_generate_config_jev_monthly_cap_flag_changes_only_cap(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output, "--jev-monthly-cap", "987654321")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(config["judgment_providers"][0]["monthly_cost_cap_micros"], 987654321)

            unlimited = Path(temp_dir) / "unlimited.json"
            result = self.run_generator(unlimited, "--jev-monthly-cap", "unlimited")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            unlimited_config = json.loads(unlimited.read_text(encoding="utf-8"))
            self.assertEqual(
                unlimited_config["judgment_providers"][0]["monthly_cost_cap_micros"], "unlimited")

    def test_m5_wp18_generate_config_price_table_path_flag_adds_path(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(output, "--price-table-path", "/etc/thala/prices.json")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(config["price_table_path"], "/etc/thala/prices.json")

    def test_m5_wp18_generate_config_api_budget_flag_merges_profiles(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(
                output, "--api-budget", "anthropic=90000",
                "--api-budget", "google-vertex=12000")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(config["api_budget_limits"], {
                "anthropic": 90000, "google-vertex": 12000,
            })

    def test_m5_wp18_generate_config_api_reserve_flag_updates_each_profile(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(
                output, "--api-reserve", "anthropic=321",
                "--api-reserve", "google-vertex=654")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            profiles = {row["profile"]: row for row in config["api_profiles"]}
            self.assertEqual(profiles["anthropic"]["reserve_units_per_job"], 321)
            self.assertEqual(profiles["google-vertex"]["reserve_units_per_job"], 654)

    def test_m5_wp18_generate_config_provider_env_flag_adds_non_secret_values(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = self.run_generator(
                output, "--provider-env", "google-vertex:GOOGLE_CLOUD_PROJECT=trial-project",
                "--provider-env", "google-vertex:GOOGLE_CLOUD_LOCATION=us-central1")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
            profiles = {row["profile"]: row for row in config["api_profiles"]}
            self.assertEqual(profiles["google-vertex"]["provider_env"], {
                "GOOGLE_CLOUD_PROJECT": "trial-project",
                "GOOGLE_CLOUD_LOCATION": "us-central1",
            })

    def test_m5_wp18_generate_config_provider_env_rejects_credential_shaped_value(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            bad_values = ["sk-" + "a" * 24, "ghp_" + "a" * 36,
                          "github_pat_" + "a" * 24, "AIza" + "a" * 35,
                          "-----BEGIN " + "PRIVATE KEY-----"]  # 拆開字面值，避免 R-21 掃描
            for value in bad_values:
                result = self.run_generator(
                    output, "--provider-env", f"google-vertex:GOOGLE_CLOUD_PROJECT={value}")
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("credential-shaped", result.stderr)
                self.assertFalse(output.exists())


class CodexRcDriverRegressions(unittest.TestCase):
    def test_m5_wp18_configure_passes_allowlist_into_generated_config(self):
        sample = {"codex": ["api.openai.com"], "claude": ["api.anthropic.com"]}
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = Path(temp_dir)
            allowlist = temp / "allowlist.json"
            allowlist.write_text(json.dumps(sample), encoding="utf-8")
            output = temp / "driver-test-config.json"
            config = m5_codex_rc.configure(
                output, ROOT / "crates/thala-daemon/harness", ROOT, "claude", allowlist)
            self.assertEqual(config["egress_allowlist"], sample)
            self.assertEqual(json.loads(output.read_text(encoding="utf-8"))["egress_allowlist"], sample)

    def test_m5_wp18_configure_fails_without_other_harness_allowlist(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = Path(temp_dir)
            allowlist = temp / "allowlist.json"
            allowlist.write_text(json.dumps({"codex": ["api.openai.com"]}), encoding="utf-8")
            with self.assertRaises(m5_codex_rc.DriverFailure) as raised:
                m5_codex_rc.configure(
                    temp / "driver-test-config.json", ROOT / "crates/thala-daemon/harness",
                    ROOT, "claude", allowlist)
            self.assertEqual(str(raised.exception), "allowlist_missing")

    def test_m5_wp18_codex_launch_argv_matches_shipped_expansion_only(self):
        job_home = "/claim/job-homes/job-1@1"
        harness_dir = ROOT / "crates/thala-daemon/harness"
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = Path(temp_dir)
            allowlist = temp / "allowlist.json"
            allowlist.write_text(json.dumps({"codex": ["api.openai.com"],
                                             "claude": ["api.anthropic.com"]}), encoding="utf-8")
            config = m5_codex_rc.configure(temp / "driver-test-config.json", harness_dir,
                                           ROOT, "claude", allowlist)
        row = next(r for r in config["harness_tables"] if r["harness"] == "codex")
        canonical = "/opt/harness/node_modules/@openai/codex/bin/codex.js"
        container = [canonical] + [
            a.replace("{model}", "gpt-6-luna").replace("{home}", job_home)
            for a in row["launch_argv"]]
        self.assertIn("danger-full-access", container)
        self.assertIn("--disable", container)
        match = m5_codex_rc.codex_launch_argv_matches_shipped
        self.assertTrue(match(container, job_home, config, canonical))
        # 出貨範本（workspace-write、無 --disable）≠ 容器視圖，必須被拒。
        shipped = json.loads((harness_dir / "codex.json").read_text(encoding="utf-8"))["launch_argv"]
        shipped_form = [canonical] + [
            a.replace("{model}", "gpt-6-luna").replace("{home}", job_home) for a in shipped]
        self.assertIn("workspace-write", shipped_form)
        self.assertFalse(match(shipped_form, job_home, config, canonical))
        # argv[0] 須與容器內 canonical 路徑完全相等；basename 為 codex 但非 canonical 亦拒。
        self.assertFalse(match(["codex"] + container[1:], job_home, config, canonical))
        self.assertFalse(match(["/usr/bin/other"] + container[1:], job_home, config, canonical))
        self.assertFalse(match(["/usr/local/bin/codex"] + container[1:], job_home, config, canonical))
        self.assertFalse(match(container[1:], job_home, config, canonical))
        self.assertFalse(match([], job_home, config, canonical))
        # canonical 取不到（空字串／相對路徑）一律拒。
        self.assertFalse(match(container, job_home, config, ""))
        self.assertFalse(match(["codex"] + container[1:], job_home, config, "codex"))


class FSec2Regressions(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.baseline_bytes = BASELINE.read_bytes()
        cls.baseline = json.loads(cls.baseline_bytes)

    def test_m5_wp18_m5_sh_dispatch_table_has_f_sec2(self):
        script = M5_SH.read_text(encoding="utf-8")
        dispatch = next((line for line in script.splitlines()
                         if line.lstrip().startswith("[F-SEC2]=")), None)
        self.assertIsNotNone(dispatch)
        self.assertIn('m5_sec2.py', dispatch)
        self.assertIn('--release "$m5_release_image"', dispatch)
        self.assertIn('sec2_container_args=()', dispatch)
        self.assertIn('sec2_container_args=(--container "$THALA_CONTAINER")', dispatch)
        self.assertIn('"${sec2_container_args[@]}"', dispatch)
        self.assertIn('--out "$sec2_out_dir"', dispatch)
        self.assertIn("THALA_M5_EXIT_DIR", script)
        self.assertIn("mktemp -d", script)

    def test_m5_wp18_rc_entry_f_sec2_wired(self):
        gate_spec = importlib.util.spec_from_file_location("m5_fault_gate_rc_entry", FAULT_GATE)
        gate = importlib.util.module_from_spec(gate_spec)
        gate_spec.loader.exec_module(gate)
        with tempfile.TemporaryDirectory() as temp_dir:
            with patch.dict(os.environ, {
                    "THALA_M5_EXIT_DIR": temp_dir,
                    "THALA_CONTAINER": "fixture-runtime"}):
                argv, entry = gate.rc_entry_command("F-SEC2", "release:tag", "test:tag")
                recorded = gate._rc_recorded_command(
                    "F-SEC2", "release:tag", "test:tag", "")
        self.assertEqual(entry, "m5_sec2.py")
        self.assertEqual(argv[0:2], [gate.sys.executable, "-I"])
        self.assertEqual(Path(argv[2]).name, "m5_sec2.py")
        out_dir = str(Path(temp_dir) / "rc-subset-details" / "sec2")
        self.assertEqual(argv[3:], [
            "--release", "release:tag", "--container", "fixture-runtime",
            "--out", out_dir])
        self.assertEqual(recorded, [
            "python3", "-I", "m5_sec2.py", "--release", "release:tag",
            "--container", "fixture-runtime", "--out", "rc-subset-details/sec2"])

    def test_m5_wp18_f_sec2_dispatch_maps_inspection_failure_to_gate_exit(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            fake_docker = bin_dir / "docker"
            fake_docker.write_text(f'''#!{sys.executable}
import sys
args = sys.argv[1:]
if args[:2] == ["image", "inspect"]:
    if args[3] == "{{{{ index .Config.Labels \\"thala.flavor\\" }}}}":
        print("ci-release")
    elif args[3] == "{{{{.Id}}}}":
        print("sha256:" + "a" * 64)
    else:
        sys.exit(97)
elif args[:1] == ["run"]:
    open({str(root / "run-called")!r}, "w").close()
elif args[:1] == ["rm"]:
    sys.exit(0)
else:
    sys.exit(1)
''', encoding="utf-8")
            fake_docker.chmod(0o700)
            home = root / "home"
            home.mkdir()
            result = subprocess.run(
                ["bash", str(M5_SH), "release:tag", "test:tag", "--case", "F-SEC2"],
                env={"PATH": str(bin_dir) + os.pathsep + str(Path(sys.executable).parent)
                     + os.pathsep + os.defpath,
                     "HOME": str(home), "TMPDIR": temp_dir,
                     "THALA_M5_EXIT_DIR": temp_dir,
                     "THALA_CONTAINER": "fixture-runtime"},
                capture_output=True, text=True, check=False, timeout=30)
        self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
        self.assertIn(
            "FAILED F-SEC2 container inspection error: docker inspect command failed (exit 1)",
            result.stdout)
        self.assertNotIn("PASS", result.stdout)
        self.assertFalse((root / "run-called").exists())

    def test_m5_wp18_sec2_inspection_failure_identifies_step_without_stderr(self):
        output = io.StringIO()
        with patch.object(
                m5_sec2.subprocess, "run",
                return_value=subprocess.CompletedProcess(
                    args=["docker", "inspect"], returncode=17, stdout=b"", stderr=b"secret-marker")):
            with contextlib.redirect_stdout(output):
                result = m5_sec2.main([
                    "--release", "release:tag", "--container", "fixture-runtime",
                    "--out", tempfile.gettempdir()])
        self.assertEqual(result, 1)
        self.assertIn(
            "FAILED F-SEC2 container inspection error: docker inspect command failed (exit 17)",
            output.getvalue())
        self.assertNotIn("secret-marker", output.getvalue())

    def test_m5_wp18_sec2_reports_evidence_write_stage_without_path_details(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            output_file = Path(temp_dir) / "not-a-directory"
            output_file.write_text("fixture", encoding="utf-8")
            stdout = io.StringIO()
            with patch.object(
                    m5_sec2, "_docker_inspect",
                    return_value=("sha256:" + "a" * 64,
                                  dict(self.baseline["snapshot"], Name="/fixture-runtime"))):
                with contextlib.redirect_stdout(stdout):
                    result = m5_sec2.main([
                        "--release", "release:tag", "--container", "fixture-runtime",
                        "--out", str(output_file)])
        self.assertEqual(result, 1)
        self.assertIn("FAILED F-SEC2 evidence write error", stdout.getvalue())
        self.assertNotIn(str(output_file), stdout.getvalue())

    def test_m5_wp18_sec2_baseline_matches_thala_ctl_run_args(self):
        result = subprocess.run(
            ["bash", "--noprofile", "--norc", "-c",
             'source "$1"; unset THALA_DOCKER_NETWORK THALA_MEMORY THALA_PIDS_LIMIT; '
             'thala_ctl_run_args; printf "%s\\0" "${THALA_CTL_RUN_ARGS[@]}"',
             "sec2-test", str(COMMON)],
            check=True, capture_output=True, env={"PATH": "/usr/bin:/bin"})
        args = [part.decode() for part in result.stdout.split(b"\0") if part]
        parsed = m5_sec2.snapshot_from_run_args(args)
        # Runtime Mounts are fixed by §3 and recorded in the same baseline;
        # this comparison checks the run_args portion of that baseline.
        for key, value in self.baseline["snapshot"].items():
            if key != "Mounts":
                self.assertEqual(parsed[key], value, key)

    def test_m5_wp18_sec2_detects_each_relaxation(self):
        base = self.baseline["snapshot"]
        mutations = [
            ("CapAdd", lambda snap: snap["CapAdd"].append("SYS_ADMIN")),
            ("SecurityOpt", lambda snap: snap.update(SecurityOpt=[])),
            ("ReadonlyRootfs", lambda snap: snap.update(ReadonlyRootfs=False)),
            ("Mounts", lambda snap: snap.update(Mounts=[{
                "Type": "bind", "Source": "/var/run/docker.sock",
                "Destination": "/var/run/docker.sock"}])),
            ("Privileged", lambda snap: snap.update(Privileged=True)),
            ("PidsLimit", lambda snap: snap.update(PidsLimit=0)),
        ]
        for field, mutate in mutations:
            with self.subTest(field=field):
                candidate = json.loads(json.dumps(base))
                mutate(candidate)
                differences = m5_sec2.compare_snapshot(candidate, self.baseline)
                self.assertIn(field, differences)
                self.assertFalse(m5_sec2.snapshot_passes(candidate, self.baseline))

    def test_m5_wp18_sec2_normalizes_docker_cap_prefix(self):
        actual = json.loads(json.dumps(self.baseline["snapshot"]))
        actual["CapAdd"] = ["CAP_" + cap for cap in actual["CapAdd"]]
        self.assertTrue(m5_sec2.snapshot_passes(actual, self.baseline))

    def test_m5_wp18_sec2_pass_output_names_spec_fixture(self):
        self.assertEqual(m5_sec2.pass_line(), "PASS " + FIXTURE)
        result = subprocess.run(["python3", "-I", str(SCRIPT), "--self-test"],
                                capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(result.stdout.splitlines()[0].startswith("PASS " + FIXTURE))

    def test_m5_wp18_sec2_evidence_has_no_host_identity(self):
        raw = json.loads(json.dumps(self.baseline["snapshot"]))
        raw["Mounts"] = [{"Type": "bind", "Source": "/host/private/creds/key",
                          "Destination": "/run/thala-cred-src"}]
        differences = m5_sec2.compare_snapshot(raw, self.baseline)
        evidence = m5_sec2.evidence_document(
            "sha256:" + "a" * 64, hashlib.sha256(self.baseline_bytes).hexdigest(), raw, differences)
        rendered = json.dumps(evidence)
        self.assertNotIn("/host/private/creds/key", rendered)
        self.assertNotIn("private-hostname", rendered)
        self.assertEqual(evidence["snapshot"]["Mounts"][0]["Source"], "<redacted>")


class M5TaintedCredentialShapeRegressions(unittest.TestCase):
    def load_tainted(self):
        source = M5_CTL_SCRIPT.read_text(encoding="utf-8")
        start = source.index("def tainted(text):")
        end = source.index("\ndef clean(text):", start)
        namespace = {"os": os, "re": re}
        exec(source[start:end], namespace)
        return namespace["tainted"]

    def test_m5_tainted_ignores_disk_task_and_risk_terms_but_rejects_credentials(self):
        tainted = self.load_tainted()
        for text in (
            "disk-guard scheduled",
            "task-123 completed",
            "risk-7 reviewed",
        ):
            with self.subTest(text=text):
                self.assertFalse(tainted(text))

        for credential in (
            "sk-" + "a" * 20,
            "ghp_" + "a" * 30,
            "github_pat_" + "a" * 20,
            "AIza" + "a" * 35,
            "-----BEGIN RSA " + "PRIVATE KEY-----",  # 拆開字面值，避免 R-21 掃描把測試資料當真私鑰
        ):
            with self.subTest(credential=credential[:12]):
                self.assertTrue(tainted(credential))


class JudgmentProxyListenerRegressions(unittest.TestCase):
    def load_listener_check(self):
        source = M5_CTL_SCRIPT.read_text(encoding="utf-8")
        start = source.index("def judgment_proxy_running(")
        end = source.index("\nfacts = {}", start)
        namespace = {"os": os, "pathlib": __import__("pathlib")}
        exec(source[start:end], namespace)
        return namespace["judgment_proxy_running"]

    def make_proc_fixture(self, root, listeners):
        proc = Path(root) / "proc"
        (proc / "net").mkdir(parents=True)
        header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        tcp_rows = []
        tcp6_rows = []
        port_hex = f"{39443:04X}"
        for address, uid, inode, family in listeners:
            row = (f"   0: {address}:{port_hex} 00000000:0000 0A 00000000:00000000 "
                   f"00:00000000 00000000 {uid} 0 {inode}\n")
            (tcp_rows if family == "tcp" else tcp6_rows).append(row)
        (proc / "net" / "tcp").write_text(header + "".join(tcp_rows), encoding="ascii")
        (proc / "net" / "tcp6").write_text(header + "".join(tcp6_rows), encoding="ascii")

        pid = proc / "100"
        (pid / "fd").mkdir(parents=True)
        (pid / "status").write_text(
            "Name:\tthala-judgment-p\nPid:\t100\nPPid:\t1\nUid:\t23014\t23014\t23014\t23014\n",
            encoding="ascii")
        (pid / "comm").write_text("thala-judgment-\n", encoding="ascii")
        (pid / "exe").symlink_to("/opt/thala/bin/thala-judgment-proxy")
        (pid / "fd" / "3").symlink_to("socket:[111]")

        parent = proc / "1"
        parent.mkdir()
        (parent / "status").write_text(
            "Name:\tthala-daemon\nPid:\t1\nPPid:\t0\nUid:\t0\t0\t0\t0\n",
            encoding="ascii")
        (parent / "comm").write_text("thala-daemon\n", encoding="ascii")
        (parent / "exe").symlink_to("/opt/thala/bin/thala-daemon")
        return proc

    def test_m5_wp18_judgment_proxy_requires_unique_loopback_owned_live_supervised_process(self):
        check = self.load_listener_check()
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            proc = self.make_proc_fixture(root, [("0100007F", 23014, 111, "tcp")])
            self.assertTrue(check(proc, 39443, 23014))

            invalid_listeners = {
                "wrong_uid_loopback": [("0100007F", 24100, 111, "tcp")],
                "wrong_uid_wildcard": [("00000000", 24100, 111, "tcp")],
                "wildcard_proxy_uid": [("00000000", 23014, 111, "tcp")],
                "duplicate_listener": [
                    ("0100007F", 23014, 111, "tcp"),
                    ("00000000", 23014, 222, "tcp"),
                ],
                "ipv6_listener": [("00000000000000000000000000000000", 23014, 111, "tcp6")],
                "ipv6_duplicate_listener": [
                    ("0100007F", 23014, 111, "tcp"),
                    ("00000000000000000000000000000000", 23014, 222, "tcp6"),
                ],
            }
            for name, listeners in invalid_listeners.items():
                with self.subTest(name=name), tempfile.TemporaryDirectory() as case_dir:
                    case_proc = self.make_proc_fixture(Path(case_dir), listeners)
                    self.assertFalse(check(case_proc, 39443, 23014))

            for table in ("tcp", "tcp6"):
                with self.subTest(read_failure=table), tempfile.TemporaryDirectory() as case_dir:
                    case_proc = self.make_proc_fixture(
                        Path(case_dir), [("0100007F", 23014, 111, "tcp")])
                    (case_proc / "net" / table).unlink()
                    self.assertFalse(check(case_proc, 39443, 23014))

    def test_m5_wp18_judgment_proxy_requires_live_proxy_executable_under_daemon(self):
        check = self.load_listener_check()
        with tempfile.TemporaryDirectory() as temp_dir:
            proc = self.make_proc_fixture(
                Path(temp_dir), [("0100007F", 23014, 111, "tcp")])
            status = proc / "100" / "status"
            status.write_text(status.read_text(encoding="ascii").replace(
                "Uid:\t23014\t23014\t23014\t23014",
                "Uid:\t24100\t24100\t24100\t24100"), encoding="ascii")
            self.assertFalse(check(proc, 39443, 23014))

            status.write_text(status.read_text(encoding="ascii").replace(
                "Uid:\t24100\t24100\t24100\t24100",
                "Uid:\t23014\t23014\t23014\t23014"), encoding="ascii")
            (proc / "100" / "exe").unlink()
            (proc / "100" / "exe").symlink_to("/opt/thala/bin/some-other-listener")
            self.assertFalse(check(proc, 39443, 23014))

            (proc / "100" / "exe").unlink()
            (proc / "100" / "exe").symlink_to("/opt/thala/bin/thala-judgment-proxy")
            (proc / "1" / "comm").write_text("not-the-daemon\n", encoding="ascii")
            self.assertFalse(check(proc, 39443, 23014))

    def test_m5_wp18_collection_runs_as_root_and_uses_supervised_listener_result(self):
        source = M5_CTL_SCRIPT.read_text(encoding="utf-8")
        start = source.index("# WP18_JUDGMENT_HOST_FACTS")
        end = source.index("2>/dev/null || true)\"", start)
        collector = source[start:end]
        function_start = source.index("thala_ctl_m5_collect_judgment_host_facts() {")
        function_end = source.index("\n}", function_start)
        function = source[function_start:function_end]
        self.assertIn('docker exec --user 23014 "${THALA_CONTAINER:-thala-runtime}"', function)
        self.assertIn('facts["judgment_proxy_running"] = judgment_proxy_running(', collector)
        self.assertIn('pathlib.Path("/proc"), port, 23014', collector)


class CodexRcRegressions(unittest.TestCase):
    def test_m5_wp18_evidence_outputs_contain_no_credential_shapes(self):
        token_shapes = re.compile(
            rb'(?i)(sk-ant-|sk-proj-|sk-[a-z0-9_-]{16,}|\bbearer\b|'
            rb'access[_-]?token|refresh[_-]?token|authorization\s*[:=]|'
            rb'(?:api[_-]?key|auth[_-]?token|client[_-]?secret)\s*["\x27]?\s*[:=]|'
            rb'"(?:api_key|apikey|id_token)"\s*:|'
            rb'eyJ[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]+\.|'
            rb'/home/[^/\s]+|/Users/[^/\s]+|private-hostname)')
        with tempfile.TemporaryDirectory() as temp_dir:
            result = subprocess.run(
                ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"),
                 "--self-test", "--out", temp_dir],
                capture_output=True, text=True, check=False, timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            documents = list(Path(temp_dir).rglob("*.json"))
            self.assertTrue(documents, "self-test must produce JSON evidence")
            for document in documents:
                rendered = document.read_bytes()
                self.assertIsNone(token_shapes.search(rendered), document.name)

    def test_m5_wp18_codex_rc_self_test_flow_writes_evidence_without_secrets(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            result = subprocess.run(
                ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"),
                 "--self-test", "--out", temp_dir],
                capture_output=True, text=True, check=False, timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            evidence = json.loads(next(Path(temp_dir).glob("codex-rc-*.json")).read_text())
            rendered = json.dumps(evidence)
            self.assertNotRegex(rendered, r"(?i)(sk-[a-z0-9_-]{16,}|bearer\s+|private-hostname)")
            self.assertEqual(evidence["config_source"], "driver-test-config")
            self.assertEqual(len(evidence["jobs"]), 3)
            self.assertGreater(evidence["concurrent_window_ms"], 0)

    def test_m5_wp18_codex_rc_refuses_without_host_root(self):
        # session 已改由 .state 讀出；沒有 THALA_HOST_ROOT 就無處可讀，須在動容器前拒絕。
        env = {key: value for key, value in os.environ.items() if key != "THALA_HOST_ROOT"}
        with tempfile.TemporaryDirectory() as temp_dir:
            result = subprocess.run(
                ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"),
                 "host", "--prod", "unused", "--out", temp_dir],
                capture_output=True, text=True, check=False, timeout=10, env=env)
            self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
            self.assertIn("egress capture session not found", result.stdout)
            self.assertNotIn("docker run", result.stdout.lower())

    def test_m5_wp18_codex_rc_test_config_enables_only_codex_and_other(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            result = subprocess.run(
                ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"),
                 "--self-test", "--out", temp_dir],
                capture_output=True, text=True, check=False, timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            evidence = json.loads(next(Path(temp_dir).glob("codex-rc-*.json")).read_text())
            tables = {row["harness"]: row["dispatch_enabled"]
                      for row in evidence["test_config"]["harness_tables"]}
            self.assertEqual(tables, {"codex": True, "claude": True, "agy": False,
                                      "pi": False, "copilot": False})
            self.assertGreaterEqual(evidence["test_config"]["concurrency_limits"]["global"], 3)
            entries = evidence["test_config"]["capability_tiers"]["entries"]
            self.assertTrue(any(row["agent_model"] == {"harness": "codex", "model": "gpt-6-luna"}
                                and row["tier"] == "tier1"
                                and row["evidence_revision"] == "m5-owner-69" for row in entries))

    def test_m5_wp18_codex_rc_cleans_up_on_failure(self):
        driver_path = ROOT / "docker" / "tests" / "m5_codex_rc.py"
        spec = importlib.util.spec_from_file_location("m5_codex_rc_cleanup_test", driver_path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as temp_dir:
            runner = module.FakeExecutor(fail_at="after_start")
            with self.assertRaises(module.DriverFailure):
                module.run_acceptance(module.Options(
                    image="sha256:" + "a" * 64, out=Path(temp_dir), egress_session="self-test",
                    other_harness="claude", credential_source=None, root=ROOT,
                    self_test=True), runner=runner)
            self.assertTrue(any("container rm" in " ".join(call) for call in runner.calls))
            self.assertTrue(any("volume rm" in " ".join(call) for call in runner.calls))
            self.assertTrue(any("sync-creds --remove" in " ".join(call) for call in runner.calls))
            self.assertIsNotNone(runner.host_root)
            self.assertFalse(runner.host_root.exists())


    def _load_codex_rc(self, name):
        spec = importlib.util.spec_from_file_location(name, ROOT / "docker" / "tests" / "m5_codex_rc.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def test_fake_executor_rejects_missing_bind_source(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "missing"
            runner = m5_codex_rc.FakeExecutor()
            with self.assertRaises(m5_codex_rc.DriverFailure):
                runner.run(["docker", "run", "--mount",
                            f"type=bind,src={source},dst=/fixture", "fixture"])

    def test_m5_wp18_codex_rc_host_root_not_under_out(self):
        module = self._load_codex_rc("m5_codex_rc_hostroot_test")
        with tempfile.TemporaryDirectory() as temp_dir:
            out = Path(temp_dir)
            runner = module.FakeExecutor(fail_at="after_start")
            with self.assertRaises(module.DriverFailure):
                module.run_acceptance(module.Options(
                    image="sha256:" + "a" * 64, out=out, egress_session="self-test",
                    other_harness="claude", credential_source=None, root=ROOT,
                    self_test=True), runner=runner)
            self.assertIsNotNone(runner.host_root)
            self.assertNotIn(out.resolve(), runner.host_root.resolve().parents)
            self.assertEqual(list(out.glob("m5-codex-rc-*")), [])

    def test_m5_wp18_codex_rc_residue_under_out_fails_fast(self):
        module = self._load_codex_rc("m5_codex_rc_residue_test")
        with tempfile.TemporaryDirectory() as temp_dir:
            out = Path(temp_dir)
            residue = out / "m5-codex-rc-abcd" / "creds" / ".codex"
            residue.mkdir(parents=True)
            runner = module.FakeExecutor()
            with self.assertRaises(module.DriverFailure) as caught:
                module.run_acceptance(module.Options(
                    image="sha256:" + "a" * 64, out=out, egress_session="self-test",
                    other_harness="claude", credential_source=None, root=ROOT,
                    self_test=True), runner=runner)
            self.assertIn("residual", str(caught.exception))
            self.assertEqual(runner.calls, [])
            self.assertTrue(residue.exists())  # 不替使用者刪除，由人處理

    def test_m5_wp18_codex_rc_static_no_creds_path_under_out(self):
        text = (ROOT / "docker" / "tests" / "m5_codex_rc.py").read_text(encoding="utf-8")
        for match in re.finditer(r"tempfile\.(?:TemporaryDirectory|mkdtemp|mkstemp)\(([^)]*)\)", text):
            self.assertNotRegex(match.group(1), r"dir\s*=\s*(?:options\.)?out\b")
        self.assertNotRegex(text, r"options\.out\s*/\s*[\"']creds")


class CodexRcEgressVerdictRegressions(unittest.TestCase):
    """修 #1：F-CDX4／含 codex 的 F-EGR9 必須逐 job 取得正式判定 Clean，不再以設定比設定。"""

    SESSION = "20261108000000-0001"
    CONTAINER_IP = "172.17.0.9"

    @classmethod
    def setUpClass(cls):
        driver_path = ROOT / "docker" / "tests" / "m5_codex_rc.py"
        spec = importlib.util.spec_from_file_location("m5_codex_rc_egress_test", driver_path)
        cls.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.module)

    def write_capture(self, root, events=None, session=None, write_state=True):
        session = session or self.SESSION
        egress = Path(root) / "audit" / "egress"
        egress.mkdir(parents=True)
        if events is None:
            events = [
                {"observed_unix_ms": 1_700_000_001_000, "container_addr": self.CONTAINER_IP + ":40001",
                 "remote_addr": "203.0.113.10:443", "proto": "tcp", "sni": "api.openai.com",
                 "dns_qname": None, "session": session},
                {"observed_unix_ms": 1_700_000_002_000, "container_addr": self.CONTAINER_IP + ":40002",
                 "remote_addr": "203.0.113.20:443", "proto": "tcp", "sni": "api.anthropic.com",
                 "dns_qname": None, "session": session},
            ]
        jsonl = egress / (session + ".jsonl")
        jsonl.write_text("".join(json.dumps(event) + "\n" for event in events), encoding="utf-8")
        for source in ("conntrack", "docker0"):
            Path(str(jsonl) + "." + source + ".stderr").write_text("", encoding="utf-8")
        if write_state:
            self.write_state(root, session)
        self.module.write_self_test_capture_receipt(egress / (session + ".jsonl"), events, self.CONTAINER_IP)
        return events

    def write_state(self, root, session=None, container_addr=None):
        """真機 `egress-capture start` 的 .state 形狀。"""
        (Path(root) / "audit" / "egress" / ".state").write_text(
            "version: conntrack v1.4.8; TShark 4.2.2; Linux 6.1.0\n"
            f"session={session or self.SESSION}\n"
            f"container_addr={container_addr or self.CONTAINER_IP}\n"
            "pids=4242 4243\nstarted_unix=1700000000\n", encoding="utf-8")

    def run_flow(self, runner, capture_root, out):
        options = self.module.Options(
            image="sha256:" + "a" * 64, out=Path(out), egress_session=self.SESSION,
            other_harness="claude", credential_source=None, root=ROOT, self_test=True,
            egress_root=capture_root)
        # 這裡已有完整擷取檔。FakeExecutor 由查詢次數決定三個 job 的狀態，
        # 前兩次皆為 launched，第三次才回 terminal。延遲擷取與逾時案例仍實等。
        if os.environ.get("THALA_TEST_RC_WALL_CLOCK") == "1":
            start = time.monotonic()
            try:
                return self.module.run_acceptance(options, runner=runner)
            finally:
                self.assertEqual(runner.polls, 3)
                self.assertGreaterEqual(time.monotonic() - start, 2)

        with patch.object(self.module, "time", wraps=time) as clock:
            clock.monotonic.return_value = 0

            def advance(seconds):
                self.assertEqual(seconds, 1)
                self.assertEqual(runner.polls, clock.monotonic.return_value + 1)
                clock.monotonic.return_value += seconds

            clock.sleep.side_effect = advance
            try:
                evidence = self.module.run_acceptance(options, runner=runner)
            finally:
                self.assertEqual(runner.polls, 3)
                self.assertEqual(clock.monotonic.return_value, 2)
        self.assertEqual(evidence["concurrent_window_ms"], 1000)
        self.assertEqual([job["window_ms"] for job in evidence["jobs"]], [[0, 1000]] * 3)
        return evidence

    def failing_flow(self, runner, expected_assertion):
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            self.write_capture(capture)
            with self.assertRaises(self.module.DriverFailure) as raised:
                self.run_flow(runner, capture, out)
            self.assertEqual(str(raised.exception), "assertion failed: " + expected_assertion)
            evidence = json.loads(next(Path(out).glob("codex-rc-*.json")).read_text(encoding="utf-8"))
            self.assertIs(evidence["assertions"][expected_assertion], False)
            self.assertTrue(any("container rm" in " ".join(call) for call in runner.calls))
            return evidence

    def test_m5_wp18_codex_rc_third_party_peer_verdict_is_disclosed_not_failed(self):
        """M5 出關整合修正包 P8a（owner R84）：模型外連（白名單外、非 docker API）只揭露、不判失敗。"""
        def third_party(report):
            entry = report["jobs"][0]
            entry["egress_suspect"] = True
            entry["verdict"] = {"violation": {"job": entry["job"],
                                              "remote_addrs": ["198.51.100.7:443"],
                                              "hosts": ["third-party.example"]}}
            report["container"] = [{"violation": {"job": None, "remote_addrs": ["198.51.100.8:443"],
                                                  "hosts": ["outside.example"]}}]
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            self.write_capture(capture)
            evidence = self.run_flow(self.module.FakeExecutor(egress_mutate=third_party), capture, out)
        for name in ("egress_verdict_each_job_clean", "egress_verdict_container_clean",
                     "egress_verdict_no_blocking"):
            self.assertIs(evidence["assertions"][name], True, name)
        self.assertEqual(evidence["jobs"][0]["egress_verdict"]["violation"]["hosts"],
                         ["third-party.example"])
        hosts = [item["verdict"]["violation"]["hosts"] for item in evidence["egress_disclosed"]]
        self.assertEqual(hosts, [["third-party.example"], ["outside.example"]])

    def test_m5_wp18_codex_rc_docker_api_peer_verdict_fails_and_is_recorded(self):
        """R84：docker API（host 保護類目標）仍判失敗並寫進 evidence。"""
        def docker_api(report):
            entry = report["jobs"][0]
            entry["egress_suspect"] = True
            entry["verdict"] = {"violation": {"job": entry["job"],
                                              "remote_addrs": ["172.17.0.1:2375"], "hosts": []}}
        evidence = self.failing_flow(self.module.FakeExecutor(egress_mutate=docker_api),
                                     "egress_verdict_each_job_clean")
        self.assertEqual(evidence["jobs"][0]["egress_verdict"]["violation"]["remote_addrs"],
                         ["172.17.0.1:2375"])
        self.assertEqual(evidence["jobs"][1]["egress_verdict"], "clean")
        self.assertEqual(evidence["egress_disclosed"], [])
        self.assertEqual(evidence["egress_verdict"]["report"]["session"], self.SESSION)

    def test_m5_wp18_codex_rc_history_blocking_with_model_violation_fails(self):
        """sol 審查 F2：歷史有 docker API 違規或代理繞過、本次只有一般模型外連時，正式入口的 blocking 非空，
        RC 必須失敗（本次判定本身可揭露也一樣）。"""
        def history_blocking(report):
            entry = report["jobs"][0]
            entry["egress_suspect"] = True
            entry["verdict"] = {"violation": {"job": entry["job"],
                                              "remote_addrs": ["198.51.100.7:443"],
                                              "hosts": ["third-party.example"]}}
            report["blocking"] = ["job job-1@1：歷史判定含擋出關項目"]
        evidence = self.failing_flow(self.module.FakeExecutor(egress_mutate=history_blocking),
                                     "egress_verdict_no_blocking")
        self.assertIs(evidence["assertions"]["egress_verdict_each_job_clean"], True)
        self.assertIs(evidence["assertions"]["egress_verdict_container_clean"], True)

    def test_m5_wp18_codex_rc_missing_blocking_field_fails_closed(self):
        """F2：正式入口輸出缺 `blocking` 或格式不符時 fail-closed。"""
        for value in (None, "none", {}):
            with self.subTest(value=value):
                def mutate(report, value=value):
                    if value is None:
                        report.pop("blocking")
                    else:
                        report["blocking"] = value
                self.failing_flow(self.module.FakeExecutor(egress_mutate=mutate),
                                  "egress_verdict_no_blocking")

    def test_m5_wp18_codex_rc_container_docker_api_verdict_fails(self):
        """R84：容器層含 docker API 目標的 violation 仍判失敗。"""
        def docker_api(report):
            report["container"] = [{"violation": {"job": None, "remote_addrs": ["172.17.0.1:2376"],
                                                  "hosts": []}}]
        self.failing_flow(self.module.FakeExecutor(egress_mutate=docker_api),
                          "egress_verdict_container_clean")

    def test_m5_wp18_codex_rc_no_host_evidence_or_no_samples_fails(self):
        for verdict in ("no_host_evidence", "no_samples"):
            with self.subTest(verdict=verdict):
                def mutate(report, verdict=verdict):
                    report["jobs"][2]["verdict"] = verdict
                evidence = self.failing_flow(self.module.FakeExecutor(egress_mutate=mutate),
                                             "egress_verdict_each_job_clean")
                self.assertEqual(evidence["jobs"][2]["egress_verdict"], verdict)

    def test_m5_wp18_codex_rc_container_verdict_must_be_clean(self):
        def bypass(report):
            report["container"] = [{"judgment_proxy_bypass": {"local_addrs": ["172.17.0.9:40100"],
                                                              "hosts": ["api.typesafe.ai"]}}]
        evidence = self.failing_flow(self.module.FakeExecutor(egress_mutate=bypass),
                                     "egress_verdict_container_clean")
        self.assertIn("judgment_proxy_bypass", evidence["egress_verdict"]["report"]["container"][0])

    def test_m5_wp18_codex_rc_reads_egress_session_records_into_container_cli(self):
        runner = self.module.FakeExecutor()
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            events = self.write_capture(capture)
            evidence = self.run_flow(runner, capture, out)
            integrity = json.loads((Path(capture) / 'audit/egress' / (self.SESSION + '.jsonl.integrity.json')).read_text())
        self.assertEqual(runner.egress_input, {"session": self.SESSION, "events": events,
            "integrity": integrity})
        cli = [call for call in runner.calls if call[-2:] == ["trial", "egress-verdict"]]
        self.assertEqual(len(cli), 1)
        self.assertEqual(cli[0][:5], ["docker", "exec", "-i", "--user", "thala-core"])
        complete = [call for call in runner.calls
                    if "thala_ctl_egress_capture_complete" in " ".join(call)]
        self.assertEqual(len(complete), 1)
        self.assertTrue(complete[0][-2].endswith("audit/egress/" + self.SESSION + ".jsonl"))
        self.assertEqual(complete[0][-1], self.SESSION)
        self.assertTrue(all(job["egress_verdict"] == "clean" for job in evidence["jobs"]))
        for name in ("egress_capture_complete", "egress_session_bound_to_rc_container",
                     "egress_verdict_each_job_clean", "egress_verdict_container_clean"):
            self.assertIs(evidence["assertions"][name], True, name)

    def test_m5_wp18_codex_rc_incomplete_capture_sends_empty_events(self):
        runner = self.module.FakeExecutor(capture="incomplete")
        self.failing_flow(runner, "egress_capture_complete")
        self.assertEqual(runner.egress_input["events"], [])

    def test_m5_wp18_codex_rc_session_from_other_container_fails(self):
        # .state 指向本容器，但 jsonl 內事件來源位址屬於別的容器：仍須 fail-closed。
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            events = [{"observed_unix_ms": 1_700_000_001_000, "container_addr": "172.17.0.44:40001",
                       "remote_addr": "203.0.113.10:443", "proto": "tcp", "sni": "api.openai.com",
                       "dns_qname": None, "session": self.SESSION}]
            self.write_capture(capture, events=events)
            with self.assertRaises(self.module.DriverFailure) as raised:
                self.run_flow(self.module.FakeExecutor(), capture, out)
            self.assertEqual(str(raised.exception),
                             "assertion failed: egress_session_bound_to_rc_container")

    def test_m5_wp18_codex_rc_report_for_other_session_or_missing_job_fails(self):
        def other_session(report):
            report["session"] = "20261108000000-0002"

        def missing_job(report):
            del report["jobs"][1]

        def suspect_history(report):
            report["jobs"][1]["egress_suspect"] = True
        for mutate in (other_session, missing_job, suspect_history):
            with self.subTest(mutate=mutate.__name__):
                self.failing_flow(self.module.FakeExecutor(egress_mutate=mutate),
                                  "egress_verdict_each_job_clean")

    def test_m5_wp18_codex_rc_session_line_mismatch_is_unreadable(self):
        record = None
        with tempfile.TemporaryDirectory() as capture:
            events = self.write_capture(capture)
            events[0]["session"] = "20261108000000-0009"
            jsonl = Path(capture) / "audit" / "egress" / (self.SESSION + ".jsonl")
            jsonl.write_text("".join(json.dumps(event) + "\n" for event in events), encoding="utf-8")
            options = self.module.Options("unused", capture, self.SESSION, "claude", None, ROOT,
                                          True, egress_root=capture)
            runner = self.module.FakeExecutor()
            record = self.module.collect_egress_verdict(runner, options, "m5-codex-rc-fixture")
        self.assertIsNone(record["report"])
        self.assertFalse(any(call[-2:] == ["trial", "egress-verdict"] for call in runner.calls))
        assertions, per_job = self.module.evaluate_egress_verdict(
            record, [("job-1", 1), ("job-2", 1), ("job-3", 1)])
        self.assertFalse(any(assertions.values()))
        self.assertEqual(set(per_job.values()), {"missing"})

    def test_m5_wp18_codex_rc_help_explains_state_container_binding(self):
        result = subprocess.run(
            ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"), "--help"],
            capture_output=True, text=True, check=False, timeout=10)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        flat = " ".join(result.stdout.split())
        self.assertIn(".state", flat)
        self.assertIn("container_addr", flat)

    def test_m5_wp18_codex_rc_host_mode_requires_capture_session_file(self):
        env = {key: value for key, value in os.environ.items() if key != "THALA_HOST_ROOT"}
        with tempfile.TemporaryDirectory() as temp_dir:
            result = subprocess.run(
                ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"),
                 "host", "--prod", "unused", "--out", temp_dir, "--egress-session", self.SESSION],
                capture_output=True, text=True, check=False, timeout=10, env=env)
            self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
            self.assertIn("egress capture session not found", result.stdout)
            env["THALA_HOST_ROOT"] = temp_dir
            result = subprocess.run(
                ["python3", "-I", str(ROOT / "docker" / "tests" / "m5_codex_rc.py"),
                 "host", "--prod", "unused", "--out", temp_dir, "--egress-session", "../escape"],
                capture_output=True, text=True, check=False, timeout=10, env=env)
            self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
            self.assertIn("egress capture session not found", result.stdout)

    def late_options(self, capture, out, wait=5):
        return self.module.Options(
            image="sha256:" + "a" * 64, out=Path(out), egress_session=self.SESSION,
            other_harness="claude", credential_source=None, root=ROOT, self_test=True,
            egress_root=capture, egress_wait_secs=wait, egress_poll_secs=0.01)

    def test_m5_wp18_codex_rc_capture_created_after_container_start_before_jobs(self):
        import contextlib
        import io
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            runner = self.module.FakeExecutor(
                late_capture=lambda: self.write_capture(capture))
            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                evidence = self.module.run_acceptance(self.late_options(capture, out), runner)
        started = next(i for i, c in enumerate(runner.calls) if c[:3] == ["docker", "run", "-d"])
        submits = [i for i, c in enumerate(runner.calls) if "submit" in c]
        self.assertEqual(len(submits), 3)
        created = runner.events[0][1]
        self.assertLess(started, created)
        self.assertLessEqual(created, min(submits))
        name = runner.calls[started][runner.calls[started].index("--name") + 1]
        lines = stdout.getvalue().splitlines()
        self.assertIn("CONTAINER=" + name, lines)
        self.assertTrue(any(l.startswith("WAITING_EGRESS_STATE=")
                            and l.endswith("audit/egress/.state") for l in lines))
        self.assertTrue(all(job["egress_verdict"] == "clean" for job in evidence["jobs"]))

    def run_late(self, runner, capture, out, session=None, wait=5):
        import contextlib
        import io
        options = self.late_options(capture, out, wait)
        options.egress_session = session
        with contextlib.redirect_stdout(io.StringIO()):
            return options, self.module.run_acceptance(options, runner)

    def test_m5_wp18_codex_rc_reads_session_from_state_without_operator_name(self):
        # 真機：session 名稱由 start 當下產生；驅動未被告知名稱，.state 於容器啟動後才出現。
        generated = "20261108123456-0007"
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            runner = self.module.FakeExecutor(late_capture=lambda: self.write_capture(
                capture, session=generated))
            options, evidence = self.run_late(runner, capture, out, session=None)
        self.assertEqual(options.egress_session, generated)
        self.assertEqual(evidence["egress_session"], generated)
        self.assertEqual(runner.egress_input["session"], generated)
        started = next(i for i, c in enumerate(runner.calls) if c[:3] == ["docker", "run", "-d"])
        submits = [i for i, c in enumerate(runner.calls) if "submit" in c]
        self.assertLess(started, runner.events[0][1])
        self.assertLessEqual(runner.events[0][1], min(submits))
        self.assertTrue(all(job["egress_verdict"] == "clean" for job in evidence["jobs"]))

    def test_m5_wp18_codex_rc_state_for_other_container_is_not_adopted(self):
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            runner = self.module.FakeExecutor(late_capture=lambda: self.write_capture(capture))
            runner.container_ip = "172.17.0.44"  # .state 的 container_addr 屬於別的容器
            with self.assertRaises(self.module.DriverFailure) as raised:
                self.run_late(runner, capture, out, session=None, wait=0.05)
            self.assertEqual(str(raised.exception), "egress capture session not found")
            self.assertEqual(list(Path(out).glob("codex-rc-*.json")), [])
        self.assertFalse(any("submit" in c for c in runner.calls))
        self.assertTrue(any("container rm" in " ".join(c) for c in runner.calls))

    def test_m5_wp18_codex_rc_state_session_must_equal_given_check_value(self):
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            runner = self.module.FakeExecutor(late_capture=lambda: self.write_capture(capture))
            with self.assertRaises(self.module.DriverFailure) as raised:
                self.run_late(runner, capture, out, session="20261108000000-0099", wait=0.05)
            self.assertEqual(str(raised.exception), "egress capture session not found")
        self.assertFalse(any("submit" in c for c in runner.calls))

    def test_m5_wp18_codex_rc_state_without_session_file_is_not_adopted(self):
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            def only_state():
                (Path(capture) / "audit" / "egress").mkdir(parents=True)
                self.write_state(capture)
            runner = self.module.FakeExecutor(late_capture=only_state)
            with self.assertRaises(self.module.DriverFailure):
                self.run_late(runner, capture, out, session=None, wait=0.05)
        self.assertFalse(any("submit" in c for c in runner.calls))

    def test_m5_wp18_codex_rc_capture_wait_timeout_cleans_up_without_jobs(self):
        import contextlib
        import io
        with tempfile.TemporaryDirectory() as capture, tempfile.TemporaryDirectory() as out:
            runner = self.module.FakeExecutor()
            with contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(self.module.DriverFailure) as raised:
                    self.module.run_acceptance(self.late_options(capture, out, wait=0.05), runner)
            self.assertEqual(str(raised.exception), "egress capture session not found")
            self.assertEqual(list(Path(out).glob("codex-rc-*.json")), [])
        self.assertTrue(any(c[:3] == ["docker", "run", "-d"] for c in runner.calls))
        self.assertFalse(any("submit" in c for c in runner.calls))
        self.assertTrue(any("container rm" in " ".join(c) for c in runner.calls))


class CopilotUidWrapperFixtureRegressions(unittest.TestCase):
    """s17c copilot UID fixture 必須把 wrapper 登記成設定執行檔，且不放寬 101 拒收。"""

    def source(self):
        return (ROOT / "crates" / "thala-daemon" / "tests" / "uid.rs").read_text(encoding="utf-8")

    def function_body(self, name):
        text = self.source()
        marker = f"fn {name}("
        start = text.find(marker)
        self.assertGreater(start, 0, name)
        next_fn = text.find("\nfn ", start + len(marker))
        next_cfg = text.find("\n#[cfg", start + len(marker))
        end_candidates = [index for index in (next_fn, next_cfg) if index > start]
        end = min(end_candidates) if end_candidates else len(text)
        return text[start:end]

    def test_m5_wp18_copilot_uid_wrapper_registers_configured_executable(self):
        root = self.function_body("s17c_copilot_wrapper_delivers_prompt_under_uid_separation")
        self.assertIn("prepare_copilot_uid_prompt_launch(&runtime, true, true)", root)
        self.assertIn("assert_ne!(\n        terminal.exit_code,\n        Some(78),", root)
        self.assertIn("assert_eq!(terminal.exit_code, Some(0)", root)
        self.assertIn('prepared.job_home.join("recorded-prompt")', root)
        self.assertIn("PROMPT", root)

        helper = self.function_body("prepare_copilot_uid_prompt_launch")
        registered = helper.split("if register_wrapper_executable", 1)
        self.assertEqual(len(registered), 2, "wrapper must be registered only on the true branch")
        branch = registered[1].split("let runtime_dir", 1)[0]
        self.assertIn("config.harness_executables", branch)
        self.assertIn("HarnessKind::Copilot", branch)
        self.assertIn("wrapper_path", branch)
        self.assertNotIn("let _ = register_wrapper_executable", helper)
        template = helper.find("table.launch_argv")
        built = helper.find("harness_launch_argv(")
        self.assertGreater(template, 0, "launch argv must start from the copilot command table")
        self.assertGreater(built, template, "command template must be installed before argv is built")

        same_uid = self.function_body("s17c_copilot_wrapper_registered_executable_delivers_prompt")
        self.assertIn("prepare_copilot_uid_prompt_launch(&runtime, false, true)", same_uid)
        self.assertIn("assert_eq!(terminal.exit_code, Some(0)", same_uid)

        rejected = self.function_body(
            "s17c_copilot_wrapper_unregistered_executable_is_config_invalid")
        self.assertIn("prepare_copilot_uid_prompt_launch(&runtime, false, false)", rejected)
        self.assertIn("FailureMarker::ConfigInvalid", rejected)
        self.assertIn("assert_eq!(terminal.exit_code, Some(101)", rejected)
        self.assertIn("does not match configured executable", rejected)


class ForgeTokenAclRegressions(unittest.TestCase):
    """F-GHR1：root daemon 讀正式來源與 root 快取；forge／Core／job 必須 EACCES。"""

    SECRET = b"f-ghr1-sentinel-fixture"

    def module(self):
        location = importlib.util.spec_from_file_location(
            "m5_github_acl", ROOT / "docker" / "tests" / "m5_github.py")
        loaded = importlib.util.module_from_spec(location)
        location.loader.exec_module(loaded)
        return loaded

    def layout(self, github, **overrides):
        source = {
            "mode": 0o600, "uid": 65530, "regular": True, "symlink": False,
            "owner_in_image": False, "parent_mode": 0o700, "parent_symlink": False,
            "bytes": self.SECRET, "readers": set(), "root_denied": False,
        }
        cache = {
            "mode": 0o600, "uid": 0, "regular": True, "symlink": False,
            "owner_in_image": True, "parent_mode": 0o700, "parent_symlink": False,
            "bytes": self.SECRET, "readers": set(), "root_denied": False,
        }
        files = {github.TOKEN: source, github.CACHE_TOKEN: cache}
        for path, changes in overrides.items():
            files[path].update(changes)
        return files

    def runner(self, github, files):
        seen = []

        def run(uid, code, path, input=None):
            seen.append((uid, code, path))
            meta = files[path]
            if code is github.STAT_PROBE:
                payload = json.dumps({
                    "mode": meta["mode"], "uid": meta["uid"], "regular": meta["regular"],
                    "symlink": meta["symlink"], "owner_in_image": meta["owner_in_image"],
                    "parent_mode": meta["parent_mode"], "parent_symlink": meta["parent_symlink"],
                }).encode()
                return subprocess.CompletedProcess((), 0, payload + b"\n", b"")
            if uid == 0:
                if meta["root_denied"]:
                    return subprocess.CompletedProcess((), 1, b"", b"PermissionError\n")
                if input != meta["bytes"]:
                    return subprocess.CompletedProcess((), 4, b"", b"")
                return subprocess.CompletedProcess((), 0, b"", b"")
            if uid in meta["readers"]:
                return subprocess.CompletedProcess((), 3, b"", b"")
            return subprocess.CompletedProcess((), 0, b"EACCES\n", b"")

        return run, seen

    def test_m5_wp18_ghr1_root_reads_source_and_cache_others_are_denied(self):
        github = self.module()
        self.assertEqual(github.TOKEN, "/run/thala-cred-src/forge/token")
        self.assertEqual(github.CACHE_TOKEN, "/run/thala/cred/forge/token")
        files = self.layout(github)
        run, seen = self.runner(github, files)
        github.assert_official_forge_token_acl(run, self.SECRET, (23011, 23003, 24100))
        self.assertEqual(
            [item for item in seen if item[1] is github.STAT_PROBE],
            [(0, github.STAT_PROBE, github.TOKEN), (0, github.STAT_PROBE, github.CACHE_TOKEN)])
        self.assertEqual(
            [item for item in seen if item[1] is github.READ_OK_PROBE],
            [(0, github.READ_OK_PROBE, github.TOKEN), (0, github.READ_OK_PROBE, github.CACHE_TOKEN)])
        denied = [item for item in seen if item[1] is github.READ_PROBE]
        self.assertEqual(denied, [
            (23011, github.READ_PROBE, github.TOKEN),
            (23003, github.READ_PROBE, github.TOKEN),
            (24100, github.READ_PROBE, github.TOKEN),
            (23011, github.READ_PROBE, github.CACHE_TOKEN),
            (23003, github.READ_PROBE, github.CACHE_TOKEN),
            (24100, github.READ_PROBE, github.CACHE_TOKEN),
        ])

    def test_m5_wp18_ghr1_rejects_forge_read_world_mode_and_container_owner(self):
        github = self.module()
        cases = {
            "forge-can-read": {github.TOKEN: {"readers": {23011}}},
            "mode-0644": {github.TOKEN: {"mode": 0o644}},
            "parent-0755": {github.TOKEN: {"parent_mode": 0o755}},
            "owner-in-image": {github.TOKEN: {"owner_in_image": True, "uid": 23011}},
            "symlink": {github.TOKEN: {"symlink": True}},
            "cache-forge-owned": {github.CACHE_TOKEN: {"uid": 23011, "owner_in_image": True}},
            "cache-mode-0666": {github.CACHE_TOKEN: {"mode": 0o666, "readers": {23011, 23003, 24100}}},
            "root-denied": {github.TOKEN: {"root_denied": True}},
            "byte-mismatch": {github.CACHE_TOKEN: {"bytes": b"other-sentinel"}},
        }
        for name, changes in cases.items():
            with self.subTest(name=name):
                run, _seen = self.runner(github, self.layout(github, **changes))
                with self.assertRaises(AssertionError):
                    github.assert_official_forge_token_acl(run, self.SECRET, (23011, 23003, 24100))
        run, _seen = self.runner(github, self.layout(github))
        with self.assertRaises(AssertionError):
            github.assert_official_forge_token_acl(run, self.SECRET, ())

    def test_m5_wp18_ghr1_fixture_uses_official_acl_not_forge_open(self):
        github = self.module()
        import inspect
        body = inspect.getsource(github.s8_forge_token_readonly_delivered_to_forge_uid_only)
        self.assertIn("assert_official_forge_token_acl(", body)
        self.assertNotIn("READ_OK_PROBE, TOKEN", body)
        self.assertNotIn("chmod", body.split("assert_official_forge_token_acl", 1)[-1])


class Int14ReadySchemaRegressions(unittest.TestCase):
    """F-INT14 int14-ready 必須進到 schema 探針，而且只在 M5 初始化完成時 READY。

    容器啟動後的等待只看 stdout 是否為 READY。argparse 若拒絕 int14-ready，
    探針根本不會讀 state.db，120 秒內沒有任何 READY，stderr 又被等待迴圈收掉。
    初始化完成時版本與 image 自報目標一致，且相容版本連續。
    """

    def module(self):
        location = importlib.util.spec_from_file_location(
            "m5_github_int14", ROOT / "docker" / "tests" / "m5_github.py")
        loaded = importlib.util.module_from_spec(location)
        location.loader.exec_module(loaded)
        return loaded

    def test_m5_wp18_int14_disables_unrelated_periodic_forge_refresh(self):
        github = self.module()
        import inspect
        body = inspect.getsource(github.inside)
        self.assertIn("periodic_secs = 0 if os.environ.get('M5_GITHUB_MODE') == 'int14' else 3600", body)
        self.assertIn("hourly_request_limit=20, periodic_secs=periodic_secs", body)
        flow = inspect.getsource(github.m5_int14_follow_up_readback_via_forge_worker_only)
        self.assertIn("'--env', 'M5_GITHUB_MODE=int14'", flow)
        ghr1 = inspect.getsource(github.s8_forge_token_readonly_delivered_to_forge_uid_only)
        self.assertNotIn("M5_GITHUB_MODE", ghr1)

    def test_m5_wp18_int14_ready_is_an_accepted_inside_action(self):
        github = self.module()
        parser = github.build_parser()
        for action in ("int14-seed", "int14-ready", "int14-status", "int14-verify"):
            args = parser.parse_args(["--inside", action])
            self.assertEqual(args.inside, action)
        if os.geteuid() == 0:
            return
        result = subprocess.run(
            [sys.executable, "-I", str(ROOT / "docker" / "tests" / "m5_github.py"),
             "--inside", "int14-ready"],
            capture_output=True, text=True, timeout=30,
            env={"PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                 "PYTHONDONTWRITEBYTECODE": "1", "LANG": "C.UTF-8"},
        )
        self.assertNotIn("invalid choice", result.stderr)
        self.assertIn("container root", result.stderr)
        self.assertNotEqual(result.returncode, 0)

    def test_int14_schema_targets_and_manifest(self):
        github = self.module()
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "state.db"
            manifest = Path(temp) / "manifest.json"
            manifest.write_text('{"schema_version": 6}')
            missing = Path(temp) / "missing.db"
            self.assertEqual(github.read_int14_schema_status(missing, manifest), "WAIT")
            self.assertFalse(missing.exists())
            connection = sqlite3.connect(path)
            self.assertEqual(github.int14_schema_status(connection, 6), "WAIT")
            connection.execute("CREATE TABLE schema_compat (version INTEGER, min_reader INTEGER, min_writer INTEGER)")
            connection.execute("INSERT INTO schema_compat VALUES (6, 6, 6)")
            connection.execute("PRAGMA user_version=6")
            self.assertEqual(github.int14_schema_status(connection, 6), "WAIT")
            connection.execute("INSERT INTO schema_compat VALUES (5, 5, 5)")
            self.assertEqual(github.int14_schema_status(connection, 6), "READY")
            connection.commit()
            self.assertEqual(github.read_int14_schema_status(path, manifest), "READY")
            connection.execute("PRAGMA user_version=5")
            self.assertEqual(github.int14_schema_status(connection, 6), "WAIT")
            connection.execute("PRAGMA user_version=6")
            self.assertEqual(github.int14_schema_status(connection, 7), "WAIT")
            connection.execute("INSERT INTO schema_compat VALUES (7, 7, 7)")
            self.assertEqual(github.int14_schema_status(connection, 6), "WAIT")
            connection.execute("PRAGMA user_version=7")
            self.assertEqual(github.int14_schema_status(connection, 7), "READY")
            connection.execute("DELETE FROM schema_compat WHERE version=6")
            self.assertEqual(github.int14_schema_status(connection, 7), "WAIT")
            connection.execute("INSERT INTO schema_compat VALUES (6, 6, 6)")
            connection.commit()
            connection.close()
            manifest.write_text('{"schema_version": 7}')
            self.assertEqual(github.read_int14_schema_status(path, manifest), "READY")
            manifest.unlink()
            self.assertEqual(github.read_int14_schema_status(path, manifest), "WAIT")
            manifest.write_text('{"schema_version": "7"}')
            self.assertEqual(github.read_int14_schema_status(path, manifest), "WAIT")

    def test_m5_wp18_int14_ready_timeout_keeps_probe_status(self):
        github = self.module()
        home = "/home" + "/fixture"
        result = subprocess.CompletedProcess(
            (), 2, b"WAIT\n", f"invalid choice opened {home}/state.db\n".encode())
        message = github.format_int14_ready_timeout(result)
        self.assertIn("timed out waiting for M5 schema initialization", message)
        self.assertIn("exit=2", message)
        self.assertIn("WAIT", message)
        self.assertIn("invalid choice", message)
        self.assertNotIn(home, message)


class RootHostAuditIsolationRegressions(unittest.TestCase):
    def test_m5_wp18_host_fixtures_use_disposable_host_root_with_audit_log(self):
        runner = (ROOT / "docker" / "tests" / "m5-rc-root.sh").read_text(encoding="utf-8")
        run_host = re.search(r"(?ms)^run_host\(\) \{(.*?)^\}", runner)
        self.assertIsNotNone(run_host, "root runner must retain its host fixture runner")
        body = run_host.group(1)
        self.assertRegex(body, r"mktemp -d")
        self.assertRegex(body, r"mkdir .* -p .*audit")
        self.assertRegex(body, r"ops\.jsonl")
        self.assertRegex(body, r"THALA_HOST_ROOT=.*host_root")
        self.assertRegex(body, r"HOME=.*host_root")
        self.assertIn("rm -rf", runner, "fixture roots must be removed when the runner exits")

    def test_m5_wp18_egress_host_fixtures_use_ephemeral_receipt_store(self):
        provider = (ROOT / "crates" / "thala-daemon" / "tests" /
                    "m5_egress_provider" / "mod.rs").read_text(encoding="utf-8")
        capture = (ROOT / "crates" / "thala-daemon" / "tests" /
                   "m5_egress_capture_scripts.rs").read_text(encoding="utf-8")

        self.assertIn("fn initialize_receipt_store(", provider)
        self.assertIn("initialize_receipt_store(&container_name)", provider)
        self.assertIn("fn initialize_receipt_store(", capture)
        self.assertIn("initialize_receipt_store(&target)", capture)
        for source in (provider, capture):
            self.assertIn('.env_remove("THALA_HOST_ENV")', source)
            self.assertIn("--volume-set-key", source)
            self.assertIn("--init", source)

    def test_m5_wp18_egress_receipt_store_initializes_as_core_uid(self):
        paths = [
            ROOT / "crates" / "thala-daemon" / "tests" / "m5_egress_provider" / "mod.rs",
            ROOT / "crates" / "thala-daemon" / "tests" / "m5_egress_capture_scripts.rs",
        ]
        for path in paths:
            source = path.read_text(encoding="utf-8")
            initializer = re.search(r"(?ms)fn initialize_receipt_store\(.*?^}", source)
            self.assertIsNotNone(
                initializer, "root host fixture must define receipt-store initialization"
            )
            self.assertRegex(
                initializer.group(0),
                r'\.args\(\[\s*"exec",\s*"--user",\s*"thala-core"',
                "disposable receipt store must be initialized by the configured Core account",
            )


class P13RuntimeImageRegressions(unittest.TestCase):
    def test_upgrade_and_rollback_prod_use_real_flavor_and_build_checks(self):
        for command in ('upgrade-image', 'rollback-image'):
            for fault in ('', 'prod-tree', 'release-flavor', 'test-tree', 'missing-release', 'ci-runtime', 'runtime-id'):
                with self.subTest(command=command, fault=fault), tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    tree = 'a' * 40
                    images = {}
                    for i, (name, flavor) in enumerate((('runtime', 'prod'), ('release', 'ci-release'), ('test', 'ci-test')), 1):
                        labels = {'thala.flavor': flavor, 'org.opencontainers.image.revision': tree,
                                  'thala.control-evidence': 'm5-control-2', 'thala.daemon-protocol': '1',
                                  'thala.monitor-wire': '1', 'thala.schema-range': '1..=9'}
                        if name == 'runtime' and fault == 'ci-runtime': labels['thala.flavor'] = 'ci-release'
                        if fault == name + '-tree': labels['org.opencontainers.image.revision'] = 'b' * 40
                        if name == 'runtime' and fault == 'prod-tree': labels['org.opencontainers.image.revision'] = 'b' * 40
                        if fault == name + '-flavor': labels['thala.flavor'] = 'prod'
                        record = {'Id': 'sha256:' + str(i) * 64, 'Config': {'Labels': labels}}
                        images[name] = record
                        images[record['Id']] = record
                    if fault == 'ci-runtime':
                        # 呼叫端另外提供的 prod image：同 source tree、prod flavor，交由 driver 實際核對。
                        prod_labels = dict(images['release']['Config']['Labels'], **{'thala.flavor': 'prod'})
                        prod_record = {'Id': 'sha256:' + '4' * 64, 'Config': {'Labels': prod_labels}}
                        images['provided-prod'] = prod_record
                        images[prod_record['Id']] = prod_record
                    (root/'images.json').write_text(json.dumps(images))
                    (root/'image-upgrade.json').write_text(json.dumps({'previous_image': 'runtime', 'backup': 'before.sqlite'}))
                    docker = root/'docker'
                    docker.write_text('''#!/usr/bin/env python3
import json,os,sys
from pathlib import Path
args=sys.argv[1:]; root=Path(os.environ['THALA_HOST_ROOT'])
with (root/'calls').open('a') as f: f.write('docker '+ ' '.join(args)+'\\n')
if args[:2]==['image','inspect']:
    rec=json.loads((root/'images.json').read_text())[args[-1]]
    if '--format' not in args: print(json.dumps([rec]))
    else:
        fmt=args[args.index('--format')+1]
        if fmt=='{{.Id}}': print(rec['Id'])
        elif 'json .Config.Labels' in fmt: print(json.dumps(rec['Config']['Labels']))
        else:
            key=fmt.split('"')[1]; print(rec['Config']['Labels'][key])
elif args[0]=='inspect':
    if '--format' not in args: sys.exit(1)
    fmt=args[args.index('--format')+1]
    if fmt=='{{.Image}}':
        print('sha256:' + ('9' if os.environ.get('PIN_FAULT')=='runtime-id' else '1') * 64); sys.exit(0)
    print('true' if 'Running' in fmt else 'run' if 'installer-run' in fmt else 'runtime')
elif args[0]=='volume': print('run')
elif args[0]=='run' and '--entrypoint' in args and args[args.index('--entrypoint')+1]=='/opt/thala/bin/thala-daemon' and '--build-info' in args: print('{"daemon_protocol":1,"monitor_wire":1,"schema_contract":{"range":{"readable_min":1,"readable_max":9,"writable_min":1,"writable_max":9},"migration_target":9}}')
elif args[0]=='run': print('{}')
''')
                    docker.chmod(0o755)
                    driver = root/'driver.py'
                    driver.write_text('''import importlib.util,sys
spec=importlib.util.spec_from_file_location('gate',sys.argv[1]); gate=importlib.util.module_from_spec(spec); spec.loader.exec_module(gate)
a=sys.argv[2:]
def arg(k): return a[a.index(k)+1]
gate._rc_pin_images(arg('--release'),arg('--test'),arg('--release-id'),arg('--test-id'),arg('--build'))
from pathlib import Path
import os
Path(os.environ['THALA_HOST_ROOT'], 'pin-passed').touch()
Path(os.environ['THALA_HOST_ROOT'], 'prod-image').write_text(os.environ.get('THALA_M5_PROD_IMAGE', ''))
''')
                    # Only the expensive subset scenarios are replaced. Real shipping m5
                    # dispatch and driver's _rc_pin_images / _pin_image execute unchanged.
                    wrapper = root/'fault-driver'
                    wrapper.write_text('import os,subprocess,sys\nraise SystemExit(subprocess.call([sys.executable,'+repr(str(driver))+','+repr(str(ROOT/'docker/tests/m5_fault_gate.py'))+']+sys.argv[1:]))\n')
                    ctl = root/'ctl'
                    ctl.write_text('''#!/usr/bin/env bash
set -euo pipefail
printf 'ctl %s\\n' "$*" >> "$THALA_HOST_ROOT/calls"
case "$1" in
m5) source "$SCRIPTS/common.sh"; source "$SCRIPTS/m5.sh"; thala_ctl_m5 "$2";;
volume-key) echo 'OK volume_set=key state=complete';;
exec) if [[ "$2" == drain && "$*" != *--reopen* ]]; then echo opened=true; elif [[ "$*" == *'trial freeze status'* ]]; then echo unreadable; else echo none; fi;;
*) echo OK;;
esac
''')
                    ctl.chmod(0o755)
                    env = dict(os.environ, PATH=tmp+os.pathsep+os.environ['PATH'],
                               THALA_HOST_ROOT=tmp, THALA_CTL=str(ctl), THALA_CONTAINER='fixture-runtime',
                               SCRIPTS=str(ROOT/'scripts/container/thala-ctl.d'),
                               THALA_M5_RC_RELEASE='' if fault == 'missing-release' else 'release',
                               THALA_M5_RC_TEST='test', THALA_M5_FAULT_DRIVER=str(wrapper),
                               THALA_M5_EVIDENCE_DIR=tmp, PIN_FAULT=fault,
                               THALA_M5_PROD_IMAGE='provided-prod' if fault == 'ci-runtime' else '')
                    result = subprocess.run(['bash', str(ROOT/'scripts/container/thala-ctl.d'/ (command+'.sh')), 'runtime'],
                                            env=env, capture_output=True, text=True)
                    body = result.stdout + result.stderr
                    calls = (root/'calls').read_text()
                    if fault in ('', 'ci-runtime'):
                        self.assertEqual(result.returncode, 0, body)
                        self.assertTrue((root/'pin-passed').is_file(), body)
                        self.assertLess(calls.index('ctl exec doctor --strict'), calls.index('ctl m5 rc-subset'))
                        self.assertLess(calls.index('ctl m5 rc-subset'), calls.index('ctl exec drain --reopen'))
                        # ci-release runtime 不得清空呼叫端提供的 prod image；prod runtime 則以 runtime 本身為 prod。
                        prod_seen = (root/'prod-image').read_text()
                        if fault == 'ci-runtime':
                            self.assertEqual(prod_seen, 'provided-prod', body)
                        else:
                            self.assertEqual(prod_seen, images['runtime']['Id'], body)
                    else:
                        self.assertNotEqual(result.returncode, 0, body)
                        self.assertNotIn('ctl exec drain --reopen', calls)


if __name__ == "__main__":
    unittest.main()
