"""R105-F10 的純 host／driver 測試：不啟動容器、CLI、模型或讀取憑證。"""
import ast
import copy
import json
import sys
import os
from pathlib import Path
import subprocess
import tempfile
import types
import unittest

ROOT = Path(__file__).resolve().parents[2]
DRIVER = ROOT / "docker/tests/m5_trial_driver.py"
PAIR = ROOT / "scripts/container/thala-ctl.d/m5-pair-run.sh"


def input_data(builder="claude-haiku-5-5"):
    model = lambda harness, name: dict(harness=harness, model=name)
    builders = [model("claude", builder), model("copilot", "mai-code-1.1-flash"), model("pi", "claude-haiku-5-5")]
    reviewers = [model("claude", "claude-sonnet-5-5"), model("pi", "claude-sonnet-5-5")]
    return dict(schema_version=1, planners=[builders[0], reviewers[0]], builders=builders, reviewers=reviewers,
                required_routes=builders+reviewers,
                tier_set=dict(revision="f10-test", entries=[dict(agent_model=m, tier=t, evidence_source="owner_assignment", evidence_revision="f10-test")
                    for m,t in [(m,"tier1") for m in builders]+[(m,"tier3") for m in reviewers]]))


def policy():
    return {"api_profiles": [{"profile": "anthropic", "endpoint": "anthropic",
             "base_url": "https://api.anthropic.com", "models": ["claude-haiku-5-5", "claude-sonnet-5-5"],
             "key_file": "pi/key", "unit_kind": "kilo_tokens", "reserve_units_per_job": 1,
             "budget_version": 1}], "api_budget_limits": {"anthropic": 10000}}


class F10HostTests(unittest.TestCase):
    def test_f_f10_offline_fi_thirteen_actual_driver_outputs(self):
        tree = ast.parse(DRIVER.read_text())
        nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in ("_fi_models", "_submit_claim")]
        self.assertEqual(len(nodes), 2)
        data = input_data()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "config").mkdir()
            bundle = types.SimpleNamespace(host_root=root, freeze=dict(measurement_input=data, freeze_digest="a"*64, target_repo="owner/repo", inject_branch="m5-inject"), measurement_input=data, manifest={})
            generated = []
            def ctl(_, *args):
                self.assertEqual(args[:2], ("exec", "submit"))
                actual=json.loads((root/"config"/"captured"/Path(args[args.index("--file")+1]).name).read_text())
                generated.append(actual)
                return 0, "OK", json.dumps(dict(claim=actual["claim"]))
            namespace=dict(Bundle=object, _Failure=RuntimeError, _read_json=lambda p: json.loads(p.read_text()), CLAIM_TEMPLATE=ROOT/"docker/tests/fixtures/m5-fault-gate/inject-claim.json", CLAIM_DIR="captured", CONFIG_BIND="/etc/thala", _ctl=ctl, OK_HEADING="OK", _json_body=json.loads, os=os, json=json)
            exec(compile(ast.Module(body=nodes, type_ignores=[]), str(DRIVER), "exec"), namespace)
            for i in range(1,11):
                for suffix in (["","-2","-3"] if i==4 else ["","-claude"] if i==5 else [""]):
                    namespace["_submit_claim"]("intercept",bundle,f"INJ-{i:02}","lane-f10",f"f10-{i}{suffix}",provider_control=suffix=="-claude")
            self.assertEqual(len(generated),13)
            for actual in generated:
                auth=actual["authorization"]
                self.assertEqual(auth["measurement_freeze"],"a"*64)
                self.assertEqual(actual["spec"]["jev_fields"]["agent_model_context"], auth["allowed_agent_models"])
                self.assertTrue(all(m in data["required_routes"] for m in auth["allowed_agent_models"]))
                self.assertIn(auth["allowed_agent_models"][0],data["builders"])
                self.assertIn(auth["allowed_agent_models"][1],data["reviewers"])
            primary=next(r for r in generated if r["claim"]=="inject-inj-05-f10-5")
            self.assertEqual(primary["authorization"]["allowed_agent_models"][0],dict(harness="pi",model="claude-haiku-5-5"))
            invalid=copy.deepcopy(bundle)
            invalid.manifest={"fi_routes":{"INJ-05":{"primary":[data["builders"][2],data["builders"][0]]}}}
            with self.assertRaises(RuntimeError): namespace["_fi_models"](invalid,"INJ-05")

    def test_f_f10_host_control_uses_roles_and_accepts_synthetic_model(self):
        for name in ("claude-haiku-5-5", "claude-fixture-next"):
            frozen=json.dumps(dict(measurement_input=input_data(name)))
            result=subprocess.run(["bash","-c",'source "$1"; thala_ctl_m5_pair_run_route_ok "$2" "claude/$3" claude/claude-sonnet-5-5',"f10",str(PAIR),frozen,name],capture_output=True,text=True)
            self.assertEqual(result.returncode,0,result.stderr)
            bad=subprocess.run(["bash","-c",'source "$1"; thala_ctl_m5_pair_run_route_ok "$2" claude/outside claude/claude-sonnet-5-5',"f10",str(PAIR),frozen],capture_output=True,text=True)
            self.assertNotEqual(bad.returncode,0)

    def test_f_f10_unsupported_control_refuses_before_side_effects(self):
        source='source "$1"; thala_ctl_usage() { echo "$*"; exit 2; }; thala_ctl_require() { echo SIDE_EFFECT; exit 99; }; thala_ctl_m5_pair_run --issue 1 --harness pi --model fixture --reviewer claude/reviewer'
        result=subprocess.run(["bash","-c",source,"f10",str(PAIR)],capture_output=True,text=True)
        self.assertEqual(result.returncode,2)
        self.assertIn("Claude",result.stdout)
        self.assertNotIn("SIDE_EFFECT",result.stdout)


    def test_f_f10_config_generator_tiers_profiles_and_defaults(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = input_data()
            (root / "input.json").write_text(json.dumps(data))
            (root / "policy.json").write_text(json.dumps(policy()))
            def generate(*extra):
                return subprocess.run([sys.executable, "-I", str(ROOT / "docker/generate-default-config.py"),
                    str(ROOT / "crates/thala-daemon/harness"), str(root / "config.json"), *extra],
                    capture_output=True, text=True)
            self.assertEqual(generate().returncode, 0)
            default = json.loads((root / "config.json").read_text())
            self.assertEqual(generate("--measurement-input", str(root / "input.json"),
                                     "--measurement-policy", str(root / "policy.json")).returncode, 0)
            config = json.loads((root / "config.json").read_text())
            self.assertEqual(config["capability_tiers"], data["tier_set"])
            self.assertEqual(config["api_profiles"], policy()["api_profiles"])
            self.assertEqual(config["api_budget_limits"], policy()["api_budget_limits"])
            self.assertEqual(generate().returncode, 0)
            self.assertEqual(json.loads((root / "config.json").read_text()), default)
            data["required_routes"].append({"harness": "codex", "model": "fixture-codex"})
            (root / "input.json").write_text(json.dumps(data))
            rejected = generate("--measurement-input", str(root / "input.json"),
                                "--measurement-policy", str(root / "policy.json"))
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("requires acceptance", rejected.stderr)

    def test_f_f10_host_checks_only_selected_profile(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "config").mkdir()
            (root / "freeze.json").write_text(json.dumps({"measurement_input": input_data()}))
            (root / "config/daemon.json").write_text(json.dumps(policy()))
            script = ROOT / "scripts/container/thala-ctl.d/m5.sh"
            shell = '''source "$1"
thala_ctl_cred_shape_check() { printf '%s\\n' "$*" >> "$CHECK_LOG"; [[ "$KEY_OK" == yes ]]; }
thala_ctl_m5_check_profiles'''
            env = {"PATH": os.defpath, "HOME": directory, "THALA_HOST_ROOT": directory,
                   "THALA_M5_EVIDENCE_DIR": directory, "CHECK_LOG": str(root / "calls"), "KEY_OK": "yes"}
            for key_ok, expected in [("yes", True), ("no", False)]:
                env["KEY_OK"] = key_ok
                result = subprocess.run(["bash", "-c", shell, "profile-check", str(script)],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout), {"anthropic": expected})
            calls = (root / "calls").read_text().splitlines()
            self.assertEqual(len(calls), 2, "two models must share one profile check")
            self.assertTrue(all(call == "pi " + str(root / "creds/pi/key") for call in calls))


if __name__ == "__main__":
    unittest.main(verbosity=2)
