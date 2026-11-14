#!/usr/bin/env python3
"""Execute both T0 guards against original argv and raw Docker inspect JSON."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import m5_t0_adapter as adapter_module
import m5_t0_upgrade as upgrade_module
from m5_t0_runtime import Runtime, OWNER_LABEL, RUN_LABEL


class AdapterRegressions(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="m5-t0-guard-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.fake = self.root / "fake-docker"
        self.records = self.root / "inspect.json"
        self.calls = self.root / "calls.jsonl"
        # No daemon is contacted. The executable serves raw inspect arrays and
        # records every actual dispatch, including those from the generated guard.
        self.fake.write_text('''#!/usr/bin/env python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
with (root / "calls.jsonl").open("a") as stream:
    stream.write(json.dumps(args) + "\\n")
records = json.loads((root / "inspect.json").read_text())
if args[:1] == ["inspect"] or args[:2] == ["volume", "inspect"]:
    target = args[-1]
    row = records.get(target) or next((row for row in records.values() if row.get("Id") == target), None)
    if row is None:
        print("No such object", file=sys.stderr)
        raise SystemExit(1)
    print(json.dumps([row]))
elif args[:1] == ["create"]:
    name = args[args.index("--name") + 1]
    labels = dict(args[i+1].split("=", 1) for i, arg in enumerate(args) if arg == "--label")
    mounts = []
    for i, arg in enumerate(args):
        if arg != "--mount":
            continue
        fields = dict(item.split("=", 1) if "=" in item else (item, True) for item in args[i+1].split(","))
        mount = dict(Type=fields["type"], Destination=fields["dst"], RW=not fields.get("readonly", False))
        if fields["type"] == "volume":
            mount.update(Name=fields["src"], Source=records[fields["src"]]["Mountpoint"])
        else:
            mount["Source"] = fields["src"]
        mounts.append(mount)
    image = next(arg for arg in args if arg.startswith("sha256:"))
    if (root / "bad-helper-source").exists():
        mounts[0]["Source"] = "/var/lib/docker/volumes/formal"
    records[name] = dict(Id="d" * 64, Name="/" + name, Config=dict(Labels=labels),
                         Image=image, HostConfig=dict(NetworkMode="none"), Mounts=mounts)
    (root / "inspect.json").write_text(json.dumps(records))
    print("d" * 64)
elif args[:1] == ["rm"]:
    target = args[-1]
    rows = {key:value for key,value in records.items() if key != target and value.get("Id") != target}
    (root / "inspect.json").write_text(json.dumps(rows))
else:
    print("ok")
''')
        self.fake.chmod(0o700)
        self.runtime = Runtime("guard-regression", temp_root=self.root, docker=str(self.fake),
                               env={"PATH": os.environ.get("PATH", os.defpath)}, user_home=self.root / "unused-home")
        r = self.runtime
        r.run_root.mkdir()
        r.host_root.mkdir()
        r.config_dir.mkdir()
        r.home.mkdir()
        r.image_id = "sha256:" + "a" * 64
        r.registered_containers[r.name] = "b" * 64
        r.registered_volumes = {name: r.owner_token for name in r.volumes.values()}
        r.volume_mountpoints = {name: str(self.root / "volumes" / name) for name in r.volumes.values()}
        self.raw = {r.name: self.container_record(r.name, "b" * 64)}
        for name in r.volumes.values():
            self.raw[name] = {"Name": name, "Labels": self.labels(name), "Mountpoint": r.volume_mountpoints[name]}
        self.save_records()
        self.adapter = adapter_module.RuntimeAdapter(r, thala_ctl="/bin/true")

    def labels(self, name):
        return {OWNER_LABEL: self.runtime.owner_token, RUN_LABEL: self.runtime.run_id,
                "thala.m5-t0.resource": name, "thala.flavor": "ci-test"}

    def container_record(self, name, cid):
        r = self.runtime
        return {"Id": cid, "Name": "/" + name, "Image": r.image_id,
                "Config": {"Image": r.image_id, "Labels": self.labels(name)},
                "HostConfig": {"NetworkMode": "none"},
                "Mounts": [dict(Type="volume", Name=vol, Source=r.volume_mountpoints[vol],
                                Destination="/" + kind, RW=True) for kind, vol in r.volumes.items()]
                          + [dict(Type="bind", Source=str(path), Destination=destination, RW=False)
                             for path, destination in ((r.config_dir, "/etc/thala"),
                                                       (r.skills_dir, "/skills"),
                                                       (r.creds_dir, "/run/thala-cred-src"))]}

    def save_records(self):
        self.records.write_text(json.dumps(self.raw))

    def dispatched(self):
        return [json.loads(line) for line in self.calls.read_text().splitlines()] if self.calls.exists() else []

    def guard(self, args):
        guard = Path(self.adapter._guard_dir()) / "docker"
        return subprocess.run([str(guard), *args], env=self.runtime.docker_env,
                              capture_output=True, text=True, timeout=10)

    def upgrade_guard(self, args, *, input_text=None):
        bin_dir = self.runtime.run_root / "upgrade-bin"
        bin_dir.mkdir(exist_ok=True)
        guard = upgrade_module.write_docker_transport(self.runtime, bin_dir)
        env = dict(self.runtime.docker_env, T0_ROOT=str(self.runtime.run_root))
        return subprocess.run([str(guard), *args], env=env, input=input_text,
                              capture_output=True, text=True, timeout=10)

    def test_upgrade_transport_rejects_decoy_run_name_without_dispatch(self):
        r = self.runtime
        for target in ("thala-runtime", f"thala-m5-t0-{r.run_id}-unregistered",
                       "thala-m5-t0-other-runtime", "c" * 64, "b" * 12):
            args = ["exec", "--user", "0", target, "true", r.name]
            with self.subTest(target=target):
                self.calls.write_text("")
                self.assertNotEqual(self.upgrade_guard(args).returncode, 0)
                self.assertNotIn(args, self.dispatched())
                for call in self.dispatched():
                    self.assertIn(call[-1], {r.name, *r.registered_volumes})

    def seed_args(self):
        bundle = self.runtime.run_root / "fixture.bundle"
        bundle.write_text("fixture")
        helper = f"thala-m5-t0-{self.runtime.run_id}-seed-repo-test"
        self.runtime._begin_create("container", helper)
        args = ["run", "--rm", "-i", "--entrypoint", "python3", "--network", "none",
                "--mount", "type=volume,src=thala-git,dst=/git",
                "--mount", f"type=bind,src={self.runtime.config_dir},dst=/etc/thala,readonly",
                "--mount", f"type=bind,src={bundle},dst=/bundle,readonly",
                self.runtime.image_ref, "-", "0", "1", str(bundle)]
        return helper, bundle, args

    def test_harness_uses_readonly_skill_and_credential_sources(self):
        original = self.adapter._docker
        config = {"api_profiles": [{"profile": "anthropic", "models": []}],
                  "paths": {}, "inherited_env": {}}
        def command(*args, **kwargs):
            if args[-2:] == ("cat", "/opt/thala/daemon.default.json"):
                return json.dumps(config).encode()
            return original(*args, **kwargs)
        with patch.object(self.adapter, "_docker", side_effect=command):
            self.adapter.install_harness_scenario()
        staged = json.loads(self.adapter._fixture_config_file.read_text())
        self.assertEqual(staged["paths"]["skills_root"], "/skills/current")
        self.assertEqual(staged["paths"]["credential_source_dir"], "/run/thala-cred-src")
        self.assertEqual(staged["paths"]["credential_source_home"], "/run/thala-cred-src")
        self.assertTrue((self.runtime.creds_dir / "claude/.credentials.json").is_file())
        self.assertTrue((self.runtime.creds_dir / "pi/vertex-key").is_file())
        with patch.object(self.runtime, "recreate_runtime") as recreate, \
                patch.object(self.adapter, "_docker", return_value=b"/claim/m5-t0/bin/curl\n"):
            self.adapter._recreate_runtime_with_fixture_config()
        self.assertEqual(recreate.call_args.kwargs["fake_judgment_curl"],
                         self.runtime.host_root / "fake-jev-curl.py")
        self.assertEqual(len([m for m in self.runtime.inspect()["Mounts"] if m["Type"] == "bind"]), 3)

    def test_recreate_rejects_image_without_claim_curl_link(self):
        self.adapter._scenario_ready = True
        self.adapter._fixture_config_file.write_text("{}")
        with patch.object(self.runtime, "recreate_runtime"), \
                patch.object(self.adapter, "_docker", return_value=b"/usr/bin/curl\n"):
            with self.assertRaisesRegex(adapter_module.AdapterError, "R24"):
                self.adapter._recreate_runtime_with_fixture_config()

    def test_actual_argv_rejected_by_adapter_and_executed_guard(self):
        r = self.runtime
        argv = [
            ["exec", "thala-runtime", "true"],
            ["exec", "--user", "0", "thala-runtime", "true", r.name],
            ["exec", f"thala-m5-t0-{r.run_id}-unregistered", "true", r.name],
            ["exec", "thala-m5-t0-other-runtime", "true"],
            ["exec", "c" * 64, "true"],  # unknown full container ID
            ["exec", "b" * 12, "true"],  # ambiguous short ID
            ["run", "-v", "thala-state:/x", r.image_ref, "true"],
            ["run", "--volume=thala-state:/x", r.image_ref, "true"],
            ["run", "--mount", "type=volume,src=thala-state,dst=/x", r.image_ref],
            ["run", "--mount=type=volume,source=thala-state,target=/x", r.image_ref, r.name],
            ["run", "--mount", "type=bind,src=/outside-run,dst=/x", r.image_ref, r.name],
            ["run", "--volumes-from", "thala-runtime", r.image_ref],
            ["run", "--volumes-from=" + "c" * 64, r.image_ref],
            ["exec", "--volumes-from", r.name, "thala-runtime", "true"],
            ["inspect", r.name, "thala-runtime"],
            ["inspect", "--type", "container", "thala-runtime"],
            ["inspect", "--type", "volume", r.name],
            ["inspect", "--type", "container", r.name, "thala-runtime"],
            ["volume", "inspect", "thala-state"],
            ["volume", "rm", r.volumes["git"]],
            ["cp", "thala-runtime:/state/state.db", str(r.run_root / "db")],
            ["--context", "other", "exec", r.name, "true"],
            ["unknown", r.name],
            ["kill", "-s", "HUP", "thala-runtime"],
            ["kill", "-s", "KILL", r.name],
        ]
        for args in argv:
            for mode in ("adapter", "guard", "upgrade"):
                with self.subTest(args=args, mode=mode):
                    self.calls.write_text("")
                    if mode == "adapter":
                        with self.assertRaises(RuntimeError):
                            self.adapter._docker(*args)
                    elif mode == "guard":
                        self.assertNotEqual(self.guard(args).returncode, 0)
                    else:
                        self.assertNotEqual(self.upgrade_guard(args).returncode, 0)
                    self.assertNotIn(args, self.dispatched())
                    # Even read-only inspect never probes an unregistered target.
                    for call in self.dispatched():
                        self.assertIn(call[-1], {r.name, *r.registered_volumes})

    def test_owned_full_id_and_name_dispatch_after_raw_inspect(self):
        for target in (self.runtime.name, "b" * 64):
            args = ["exec", "--user", "0", target, "true"]
            self.assertEqual(self.adapter._docker(*args), b"ok\n")
            self.assertEqual(self.guard(args).returncode, 0)
            self.assertEqual(self.upgrade_guard(args).returncode, 0)
            self.assertIn(args, self.dispatched())

    def test_formal_sec2_typed_inspect_checks_owned_target_before_dispatch(self):
        for target in (self.runtime.name, "b" * 64):
            args = ["inspect", "--type", "container", target]
            self.assertTrue(json.loads(self.adapter._docker(*args)))
            self.assertEqual(self.guard(args).returncode, 0)
            self.assertEqual(self.upgrade_guard(args).returncode, 0)
            self.assertIn(args, self.dispatched())

    def test_reload_hup_checks_the_actual_container_target(self):
        args = ["kill", "-s", "HUP", self.runtime.name]
        self.assertEqual(self.adapter._docker(*args), b"ok\n")
        self.assertEqual(self.guard(args).returncode, 0)
        self.assertEqual(self.upgrade_guard(args).returncode, 0)

    def test_raw_inspect_wrong_owner_or_id_or_mount_refuses_dispatch(self):
        r = self.runtime
        mutations = [lambda row: row["Config"]["Labels"].update({OWNER_LABEL: "foreign"}),
                     lambda row: row.update(Id="c" * 64),
                     lambda row: row.update(Name="/thala-runtime"),
                     lambda row: row["Mounts"].append(dict(Type="volume", Name="thala-state",
                         Source="/var/lib/docker/volumes/formal", Destination="/extra", RW=True))]
        original = json.loads(json.dumps(self.raw[r.name]))
        for mutation in mutations:
            self.raw[r.name] = json.loads(json.dumps(original))
            mutation(self.raw[r.name])
            self.save_records()
            args = ["exec", r.name, "true"]
            with self.subTest(mutation=mutation):
                self.calls.write_text("")
                with self.assertRaises(RuntimeError):
                    self.adapter._docker(*args)
                self.assertNotEqual(self.guard(args).returncode, 0)
                self.assertNotEqual(self.upgrade_guard(args).returncode, 0)
                self.assertNotIn(args, self.dispatched())

    def test_upgrade_checks_registered_helper_owner_run_and_full_id(self):
        r = self.runtime
        helper = f"thala-m5-t0-{r.run_id}-helper"
        cid = "d" * 64
        r.registered_containers[helper] = cid
        original = self.container_record(helper, cid)
        for target in (helper, cid):
            for field, value in ((None, None), (OWNER_LABEL, "foreign"),
                                 (RUN_LABEL, "other"), ("Id", "e" * 64)):
                row = json.loads(json.dumps(original))
                if field == "Id":
                    row[field] = value
                elif field:
                    row["Config"]["Labels"][field] = value
                self.raw[helper] = row
                self.save_records()
                self.calls.write_text("")
                args = ["exec", "--user", "0", target, "true", r.name]
                with self.subTest(target=target, field=field):
                    result = self.upgrade_guard(args)
                    self.assertEqual(result.returncode == 0, field is None)
                    self.assertEqual(args in self.dispatched(), field is None)

    def test_upgrade_volume_inspect_requires_registered_owner(self):
        r = self.runtime
        own_volume = r.volumes["git"]
        for volume in (own_volume, "thala-git", f"thala-m5-t0-{r.run_id}-unregistered",
                       "thala-m5-t0-other-git"):
            args = ["volume", "inspect", volume]
            with self.subTest(volume=volume):
                self.calls.write_text("")
                self.assertEqual(self.upgrade_guard(args).returncode == 0, volume == own_volume)
                self.assertEqual(args in self.dispatched(), volume == own_volume)
        for label in (OWNER_LABEL, RUN_LABEL):
            self.raw[own_volume]["Labels"][label] = "foreign"
            self.save_records()
            self.calls.write_text("")
            args = ["volume", "inspect", own_volume]
            with self.subTest(label=label):
                self.assertNotEqual(self.upgrade_guard(args).returncode, 0)
                # The raw inspect is necessary to discover mismatched labels;
                # there must be no second, authorized forwarding of the call.
                self.assertEqual(self.dispatched().count(args), 1)
            self.raw[own_volume]["Labels"][label] = self.labels(own_volume)[label]

    def test_upgrade_preflight_exceptions_require_valid_target_before_fake_facts(self):
        r = self.runtime
        observations = {key: True for key in (
            "judgment_endpoint_strict", "judgment_uid_present",
            "judgment_proxy_uid_present", "judgment_proxy_running")}
        (r.run_root / "raw.json").write_text(json.dumps({"host_observations": observations}))
        marker = "# WP18_JUDGMENT_HOST_FACTS"
        for target in (r.name, "b" * 64, "thala-runtime", "c" * 64):
            args = ["exec", "--user", "23014", target, "python3", "-c", marker, r.name]
            with self.subTest(target=target):
                self.calls.write_text("")
                result = self.upgrade_guard(args)
                if target in (r.name, "b" * 64):
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(json.loads(result.stdout), observations)
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(result.stdout, "")
                self.assertNotIn(args, self.dispatched())
        payload = '{"fixture": "stdin-host-facts"}'
        args = ["exec", "-i", "--user", "thala-core", r.name,
                "thala", "trial", "preflight", "--format", "json"]
        result = self.upgrade_guard(args, input_text=payload)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((r.run_root / "host-facts.json").read_text(), payload)
        self.assertIn(args, self.dispatched())
        rejected = [*args[:4], "thala-runtime", *args[5:], r.name]
        self.assertNotEqual(self.upgrade_guard(rejected, input_text="foreign").returncode, 0)
        self.assertEqual((r.run_root / "host-facts.json").read_text(), payload)
        self.assertNotIn(rejected, self.dispatched())

    def test_upgrade_ps_and_image_inspect_are_limited_to_preflight_queries(self):
        r = self.runtime
        query = ["ps", "--filter", "status=running", "--format", "{{.Names}}"]
        self.assertEqual(self.upgrade_guard(query).stdout.strip(), r.name)
        self.assertNotIn(query, self.dispatched())
        for args in (["image", "inspect", r.image_id],
                     ["image", "inspect", "--format", "{{.Id}}", r.image_id]):
            result = self.upgrade_guard(args)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(args, self.dispatched())
        for args in (["ps"], [*query, "--all"],
                     ["image", "inspect", r.name],
                     ["image", "inspect", r.image_id, "thala-runtime"],
                     ["image", "inspect", "--format", r.image_id, "thala-runtime"]):
            with self.subTest(args=args):
                self.assertNotEqual(self.upgrade_guard(args).returncode, 0)
                self.assertNotIn(args, self.dispatched())

    def test_seed_extra_mount_volume_from_and_duplicate_target_are_refused(self):
        helper, bundle, args = self.seed_args()
        guard = Path(self.adapter._guard_dir(seed_helper=helper, seed_bundle=str(bundle))) / "docker"
        extras = [["--mount", "type=volume,src=thala-state,dst=/state"],
                  ["-v", "thala-state:/x"], ["--volumes-from", "thala-runtime"],
                  ["--volumes-from", "c" * 64], ["--name", "thala-runtime"],
                  ["--mount", "type=volume,src=thala-m5-t0-other-git,dst=/extra"]]
        for extra in extras:
            mutated = [args[0], *extra, *args[1:]]
            with self.subTest(extra=extra):
                self.calls.write_text("")
                result = subprocess.run([str(guard), *mutated], env=self.runtime.docker_env,
                                        capture_output=True, timeout=10)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(any(call[0] in {"create", "run", "start"} for call in self.dispatched()))
        created = adapter_module.seed_create_argv(self.runtime, args, helper, str(bundle))
        self.assertNotIn("type=volume,src=thala-git,dst=/git", created)
        self.assertIn(f"type=volume,src={self.runtime.volumes['git']},dst=/git", created)
        self.assertIn(self.runtime.image_id, created)

    def test_seed_raw_volume_owner_mismatch_prevents_create(self):
        helper, bundle, args = self.seed_args()
        self.raw[self.runtime.volumes["git"]]["Labels"][OWNER_LABEL] = "foreign"
        self.save_records()
        guard = Path(self.adapter._guard_dir(seed_helper=helper, seed_bundle=str(bundle))) / "docker"
        result = subprocess.run([str(guard), *args], env=self.runtime.docker_env, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(call[0] in {"create", "run"} for call in self.dispatched()))

    def test_seed_guard_creates_registered_helper_and_parent_preserves_then_removes(self):
        helper, bundle, args = self.seed_args()
        guard = Path(self.adapter._guard_dir(seed_helper=helper, seed_bundle=str(bundle))) / "docker"
        result = subprocess.run([str(guard), *args], env=self.runtime.docker_env,
                                input="original stdin", capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        journal = [json.loads(line) for line in (guard.parent / "seed-repo.jsonl").read_text().splitlines()]
        self.assertEqual([row["state"] for row in journal], ["pending", "created"])
        self.assertIn(("container", helper), self.runtime.pending_creates)
        self.adapter._recover_seed_helper(helper)
        self.assertNotIn(helper, self.runtime.registered_containers)
        self.assertNotIn(("container", helper), self.runtime.pending_creates)
        self.assertIn(["start", "--attach", "--interactive", helper], self.dispatched())
        self.assertIn(["rm", "-f", "d" * 64], self.dispatched())

    def test_seed_original_helper_inspect_mount_source_mismatch_prevents_start(self):
        helper, bundle, args = self.seed_args()
        (self.root / "bad-helper-source").touch()
        guard = Path(self.adapter._guard_dir(seed_helper=helper, seed_bundle=str(bundle))) / "docker"
        result = subprocess.run([str(guard), *args], env=self.runtime.docker_env,
                                capture_output=True, text=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("原始 inspect", result.stderr)
        self.assertFalse(any(call[0] == "start" for call in self.dispatched()))
        self.adapter._recover_seed_helper(helper)
        self.assertIn(["rm", "-f", "d" * 64], self.dispatched())

    def test_seed_timeout_recovers_exact_pending_helper_and_cleans_it(self):
        r = self.runtime
        bundle = r.run_root / "seed.bundle"
        bundle.write_text("fixture")
        process = unittest.mock.MagicMock()
        process.__enter__.return_value = process
        process.pid = 123456

        def interrupted(*_args, **_kwargs):
            helper = next(name for kind, name in r.pending_creates if kind == "container")
            self.assertNotIn(helper, r.registered_containers)
            self.raw[helper] = self.container_record(helper, "d" * 64)
            self.save_records()
            raise subprocess.TimeoutExpired("seed-repo", 180)

        calls = 0
        def communicate(*args, **kwargs):
            nonlocal calls
            calls += 1
            return interrupted() if calls == 1 else ("", "")
        process.communicate.side_effect = communicate
        real_popen = subprocess.Popen
        with patch.object(adapter_module.subprocess, "Popen", side_effect=lambda argv, **kw:
                          process if argv[0] == self.adapter.thala_ctl else real_popen(argv, **kw)), \
                patch.object(adapter_module.os, "killpg") as kill:
            with self.assertRaises(subprocess.TimeoutExpired):
                self.adapter.cli("seed-repo", str(bundle))
            kill.assert_called_once_with(process.pid, adapter_module.signal.SIGKILL)
        self.assertFalse(r.pending_creates)
        self.assertFalse(r.unresolved_creates)
        self.assertEqual(set(r.registered_containers), {r.name})
        self.assertIn(["rm", "-f", "d" * 64], self.dispatched())
        self.assertTrue(list((r.host_root / "seed-helper-evidence").glob("*-inspect.json")))

    def test_recovered_foreign_helper_is_never_removed_and_cleanup_fails(self):
        helper, _, _ = self.seed_args()
        self.raw[helper] = self.container_record(helper, "d" * 64)
        self.raw[helper]["Config"]["Labels"][OWNER_LABEL] = "foreign"
        self.save_records()
        with self.assertRaises(RuntimeError):
            self.adapter._recover_seed_helper(helper)
        self.assertIn(("container", helper), self.runtime.unresolved_creates)
        self.assertTrue(self.runtime.cleanup(preserve_volumes=True))
        self.assertNotIn(["rm", "-f", "d" * 64], self.dispatched())

    def test_stage_rejects_paths_outside_t0_claim_directory(self):
        for path in ("/claim/production.json", "/claim/m5-t0/../escape.json", "/tmp/input.json"):
            with self.subTest(path=path), self.assertRaises(adapter_module.AdapterError):
                self.adapter.stage_json(path, {})

    def test_skill_list_digest_hashes_name_sorted_entries_only(self):
        entries = [{"name": "z", "digest": "b" * 64}, {"name": "a", "digest": "a" * 64}]
        canonical = json.dumps(sorted(entries, key=lambda entry: entry["name"]),
                               sort_keys=True, separators=(",", ":")).encode()
        self.assertEqual(adapter_module._skill_list_digest(entries), hashlib.sha256(canonical).hexdigest())

    def test_cli_rejects_unapproved_host_entrypoint(self):
        with self.assertRaisesRegex(adapter_module.AdapterError, "allowlist"):
            self.adapter.cli("down")


if __name__ == "__main__":
    unittest.main()
