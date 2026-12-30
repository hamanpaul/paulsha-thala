"""以臨時 Git checkout 執行操作手冊的 gate 與 bundle 範例。"""

import json
from pathlib import Path
import re
import unittest

import test_m7_seed_repo as seed


DOCUMENT = Path(__file__).resolve().parents[1] / "docs/m7-multi-repo-upgrade.md"


def examples(language):
    return re.findall(rf"^```{language}\n(.*?)^```$", DOCUMENT.read_text(encoding="utf-8"),
                      flags=re.MULTILINE | re.DOTALL)


class UpgradeGuide(unittest.TestCase):
    def setUp(self):
        # 沿用種入測試的環境，包含隔離的 HOME 與不會呼叫主機服務的命令。
        fixture = self.fixture = seed.SeedRepo()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()

    def test_convert_old_settings_without_retargeting(self):
        fixture = self.fixture
        snippet = next(block for block in examples("bash") if block.startswith("alpha_id="))
        script = snippet.split("<<'PYTHON'\n", 1)[1].split("\nPYTHON", 1)[0]
        for old_id in ["", "alpha"]:
            original = {"repo_id": old_id, "repo_dir": str(fixture.alpha),
                        "forge": {"repo_slug": "team/alpha"}, "managed_release": True}
            fixture.config.write_text(json.dumps(original), encoding="utf-8")
            target = fixture.root / "daemon.next.json"
            fixture.command("python3", "-I", "-c", script, fixture.root, "alpha",
                            fixture.alpha, fixture.beta)
            actual = json.loads(target.read_text(encoding="utf-8"))
            self.assertEqual(json.loads(fixture.config.read_text(encoding="utf-8")), original)
            self.assertEqual(actual, {"managed_release": True, "repos": [
                {"repo_id": "alpha", "repo_dir": str(fixture.alpha), "forge": original["forge"]},
                {"repo_id": "team/beta", "repo_dir": str(fixture.beta), "target_branch": "main"},
            ]})
            target.unlink()

    def test_seed_guide_bundle_and_run_candidate_python(self):
        fixture = self.fixture
        rust, python, config = map(json.loads, examples("json"))
        self.assertEqual((rust["id"], rust["revision"]), (python["id"], python["revision"]))
        self.assertEqual(rust["required_environment"], "runner=cargo-test")
        self.assertEqual(python["required_environment"], "runner=worktree-exec\npackage=sample_math")
        for item in config["repos"]:
            item["repo_dir"] = str(fixture.root / Path(item["repo_dir"]).relative_to("/srv/thala/data"))
        fixture.config.write_text(json.dumps(config), encoding="utf-8")
        old = fixture.source("old")
        fixture.seed(old, "--repo", "alpha")
        old_head = fixture.head(fixture.alpha)
        src = fixture.source("new")
        entry = src / python["how_to_execute"]
        entry.parent.mkdir(parents=True)
        entry.write_text(examples("python")[0], encoding="utf-8")
        (src / ".thala/gates/integration.json").write_text(json.dumps(python), encoding="utf-8")
        (src / "sample_math.py").write_text("VALUE = 17\n", encoding="utf-8")
        (src / "tests").mkdir()
        (src / "tests/test_math.py").write_text(
            "import unittest, sample_math\n"
            "class Example(unittest.TestCase):\n"
            "    def test_value(self): self.assertEqual(sample_math.VALUE, 17)\n",
            encoding="utf-8",
        )
        fixture.command("git", "-C", src, "add", ".")
        fixture.command("git", "-C", src, "-c", "user.name=Fixture", "-c",
                        "user.email=fixture@example.invalid", "commit", "-qm", "加入 gate")
        bundle = fixture.root / "beta.bundle"
        fixture.command("git", "-C", src, "bundle", "create", bundle, "HEAD", "refs/heads/main")
        fixture.command("git", "-C", src, "bundle", "verify", bundle)
        self.assertIn("CLONED", fixture.seed("--repo", "team/beta", bundle))
        self.assertEqual(fixture.head(fixture.alpha), old_head)
        self.assertEqual(fixture.head(fixture.beta), fixture.head(src))
        command = ["python3", "-B", fixture.beta / python["how_to_execute"]]
        fixture.command(*command)
        # 只改候選 checkout，原來源仍可通過。確認入口真的會測到候選版本。
        (fixture.beta / "sample_math.py").write_text("VALUE = 18\n", encoding="utf-8")
        fixture.command(*command, status=1)
        fixture.command("python3", "-B", entry)
