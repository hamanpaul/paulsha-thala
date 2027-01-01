"""cleanup.py 的離線測試：真實的目錄與程序，docker 由假的命令代替。"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "direct/cleanup.py"
DOCKER = r'''#!/usr/bin/env python3
import json, os, sys
path = os.environ["FAKE_DOCKER"]; state = json.load(open(path)); args = sys.argv[1:]
if state.get("down"): sys.exit("Cannot connect")
images = state["images"]
if args[:2] == ["image", "ls"]: print("\n".join(i["Id"] for i in images))
elif args[:2] == ["ps", "-aq"]: print("\n".join(str(n) for n in range(len(state["containers"]))))
elif args[0] == "inspect": print("\n".join(state["containers"]))
elif args[:3] == ["image", "inspect", "--format"]: print(next(i["Id"] for i in images if args[4] in i["RepoTags"]))
elif args[:2] == ["image", "inspect"]: print(json.dumps([i for i in images if i["Id"] in args[2:]]))
elif args[:2] == ["image", "rm"]:
    for i in images: i["RepoTags"] = [t for t in i["RepoTags"] if t != args[2]]
    state["images"] = [i for i in images if i["RepoTags"]]; json.dump(state, open(path, "w"))
else: sys.exit("unexpected " + " ".join(args))
'''
ids = {name: f"sha256:{digit * 64}" for name, digit in (("old", "1"), ("previous", "2"), ("current", "3"), ("next", "4"))}
order = list(ids)


def runtime(name):
    return f"img-{ids[name][7:23]}"


def created(name):
    return f"2027-01-0{order.index(name) + 1}T00:00:00.123456789Z"


class CleanupTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.runtimes = self.home / "runtimes"
        for name in ids:
            path = self.runtimes / runtime(name)
            (path / "bin").mkdir(parents=True)
            (path / "bin/tool").write_bytes(b"x" * 5000)
            (path / "export.json").write_text(json.dumps({"Id": ids[name], "exported_at": created(name)}))
            os.chmod(path / "bin", 0o555)
            os.chmod(path, 0o555)
        self.addCleanup(subprocess.run, ["chmod", "-R", "u+w", str(self.runtimes)], check=False)
        (self.runtimes / "current").symlink_to(runtime("current"))
        self.record(hours=30)
        docker = self.home / "bin/docker"
        docker.parent.mkdir()
        docker.write_text(DOCKER)
        docker.chmod(0o755)
        self.docker()

    def record(self, hours, **changes):
        value = {"previous_runtime": runtime("previous"), "runtime": runtime("current"), "created_unix": int(time.time() - hours * 3600)}
        (self.home / "record.json").write_text(json.dumps({**value, **changes}))

    def docker(self, containers=(), down=False, **tags):
        images = [{"Id": ids[name], "RepoTags": tags.get(name, [f"thala-m6:{digit * 8}"]), "Size": 6_000_000_000, "Created": created(name)}
                  for name, digit in zip(ids, "1234")]
        (self.home / "docker.json").write_text(json.dumps({"images": images, "containers": list(containers), "down": down}))

    def images(self):
        return [next(k for k, v in ids.items() if v == image["Id"]) for image in json.loads((self.home / "docker.json").read_text())["images"]]

    def left(self):
        return [name for name in ids if (self.runtimes / runtime(name)).exists()]

    def cleanup(self, *extra, expect=0):
        done = subprocess.run(
            [sys.executable, "-I", SCRIPT, "--runtimes", self.runtimes, "--record", self.home / "record.json", "--log", self.home / "log", *extra],
            env={"PATH": f"{self.home / 'bin'}:{os.environ['PATH']}", "FAKE_DOCKER": str(self.home / "docker.json"), "LC_ALL": "C.UTF-8"},
            capture_output=True, text=True,
        )
        self.assertEqual(done.stderr, "")
        self.assertEqual(done.returncode, expect, done.stdout)
        return done.stdout

    def test_preview_changes_nothing_and_matches_what_is_removed(self):
        preview = self.cleanup()
        self.assertTrue(preview.startswith("OK 可清理 6.0 GB"), preview)
        self.assertEqual((self.left(), self.images()), (order, order))
        self.assertFalse((self.home / "log").exists())
        applied = self.cleanup("--apply")
        self.assertEqual([line.replace("可刪除", "已刪除") for line in preview.splitlines()[1:]], applied.splitlines()[1:])
        self.assertEqual((self.left(), self.images()), (order[1:], order[1:]))
        removed = json.loads((self.home / "log").read_text())["removed"]
        self.assertEqual([row["name"] for row in removed], [runtime("old"), "thala-m6:11111111"])
        self.assertTrue(self.cleanup("--apply").startswith("OK 已清理 0 B"))

    def test_waits_until_the_new_version_has_been_running(self):
        self.record(hours=2)
        self.assertIn("未滿 24 小時", self.cleanup("--apply"))
        self.assertEqual((self.left(), self.images()), (order, order))
        self.cleanup("--apply", "--min-age", "1")
        self.assertEqual(self.left(), order[1:])

    def test_refuses_while_the_rollback_target_is_unclear(self):
        for changes in ({"runtime": runtime("old")}, {"previous_runtime": "../x"}, {"created_unix": "now"}):
            self.record(30, **changes)
            self.assertTrue(self.cleanup("--apply", expect=3).startswith("REFUSED"))
        (self.home / "record.json").unlink()
        self.assertIn("無法確認退回目標", self.cleanup("--apply"))
        (self.runtimes / "current").unlink()
        self.cleanup("--apply", expect=3)
        self.assertEqual((self.left(), self.images()), (order, order))

    def test_unknown_items_are_listed_but_kept(self):
        (self.runtimes / "notes").mkdir()
        fake = self.runtimes / "img-aaaaaaaaaaaaaaaa"
        fake.mkdir()
        (fake / "export.json").write_text(json.dumps({"Id": ids["old"], "exported_at": created("old")}))
        outside = self.home / "outside"
        outside.mkdir()
        (outside / "export.json").write_text(json.dumps({"Id": "sha256:" + "b" * 64, "exported_at": created("old")}))
        (self.runtimes / "img-bbbbbbbbbbbbbbbb").symlink_to(outside)
        self.docker(old=["thala-m6:11111111", "my-tool:keep"])
        out = self.cleanup("--apply")
        self.assertEqual(out.count("認不出來源"), 3, out)
        self.assertIn("有其他名稱", out)
        self.assertTrue(all(path.exists() for path in (self.runtimes / "notes", fake, outside)))
        self.assertIn("old", self.images())

    def test_items_in_use_are_kept(self):
        process = subprocess.Popen(["sleep", "30"], cwd=self.runtimes / runtime("old"))
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        self.docker(containers=[ids["old"]])
        out = self.cleanup("--apply")
        self.assertIn(f"程序 {process.pid} 使用中", out)
        self.assertIn("容器使用中", out)
        self.assertEqual((self.left(), self.images()), (order, order))

    def test_interrupted_removal_is_finished_next_time(self):
        os.chmod(self.runtimes / runtime("old"), 0o755)
        (self.runtimes / runtime("old")).rename(self.runtimes / f".deleting-{runtime('old')}")
        self.cleanup("--apply")
        self.assertEqual(sorted(path.name for path in self.runtimes.iterdir()), sorted([*map(runtime, order[1:]), "current"]))

    def test_docker_failure_still_cleans_directories(self):
        self.docker(down=True)
        self.assertIn("無法查詢映像", self.cleanup("--apply"))
        self.assertEqual(self.left(), order[1:])


if __name__ == "__main__":
    unittest.main()
