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
import json, os, subprocess, sys
path = os.environ["FAKE_DOCKER"]; state = json.load(open(path)); args = sys.argv[1:]
if state.get("down"): sys.exit("Cannot connect")
images = state["images"]
if args[:2] == ["image", "ls"]: print("\n".join(i["Id"] for i in images))
elif args[:2] == ["ps", "-aq"]: print("\n".join(str(n) for n in range(len(state["containers"]))))
elif args[0] == "inspect": print("\n".join(state["containers"]))
elif args[:3] == ["image", "inspect", "--format"]: print(next(i["Id"] for i in images if args[4] in [i["Id"], *i["RepoTags"]]))
elif args[:2] == ["image", "inspect"]:
    # 列出之後才開始使用。
    if state["user"]: subprocess.Popen(["sleep", "3"], cwd=state["user"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    print(json.dumps([i for i in images if i["Id"] in args[2:]]))
elif args[:2] == ["image", "rm"]:
    if state.get("stuck"): sys.exit("image is being used")
    for i in images: i["RepoTags"] = [t for t in i["RepoTags"] if t != args[2]]
    state["images"] = [i for i in images if i["RepoTags"] and i["Id"] != args[2]]; json.dump(state, open(path, "w"))
else: sys.exit("unexpected " + " ".join(args))
'''
ids = {name: f"sha256:{digit * 64}" for name, digit in (("old", "1"), ("previous", "2"), ("current", "3"), ("next", "4"))}
order = list(ids)


def runtime(name):
    return f"img-{ids[name][7:23]}"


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
            # 單一帳號容器的匯出紀錄只有 Id，新舊以檔案時間判斷。
            (path / "export.json").write_text(json.dumps({"Id": ids[name]}))
            os.utime(path / "export.json", (1_800_000_000 + order.index(name),) * 2)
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

    def docker(self, containers=(), down=False, stuck=False, user=None, **tags):
        images = [{"Id": ids[name], "RepoTags": tags.get(name, [f"thala:{digit}"]), "Size": 6_000_000_000} for name, digit in zip(ids, "1234")]
        # 同一台主機上其他部署的映像，標籤格式相同。
        images.append({"Id": "sha256:" + "9" * 64, "RepoTags": ["thala:9"], "Size": 1})
        (self.home / "docker.json").write_text(json.dumps(
            {"images": images, "containers": list(containers), "down": down, "stuck": stuck, "user": user}))

    def images(self):
        left = [image["Id"] for image in json.loads((self.home / "docker.json").read_text())["images"]]
        self.assertIn("sha256:" + "9" * 64, left)
        return [name for name in ids if ids[name] in left]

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
        self.assertTrue(preview.startswith("OK 可清理最多 6.0 GB"), preview)
        self.assertEqual((self.left(), self.images()), (order, order))
        self.assertFalse((self.home / "log").exists())
        applied = self.cleanup("--apply")
        self.assertEqual([line.replace("可刪除", "已刪除") for line in preview.splitlines()[1:]], applied.splitlines()[1:])
        self.assertEqual((self.left(), self.images()), (order[1:], order[1:]))
        removed = json.loads((self.home / "log").read_text())
        self.assertEqual((removed["version"], removed["tags"]), (runtime("old"), ["thala:1"]))
        self.assertTrue(self.cleanup("--apply").startswith("OK 已清理，最多 0 B"))

    def test_waits_until_the_new_version_has_been_running(self):
        self.record(hours=2)
        self.assertIn("未滿 24 小時", self.cleanup("--apply"))
        self.assertEqual((self.left(), self.images()), (order, order))
        self.cleanup("--apply", "--min-age", "1")
        self.assertEqual(self.left(), order[1:])

    def test_refuses_while_the_rollback_target_is_unclear(self):
        for changes in ({"runtime": runtime("old")}, {"previous_runtime": "../x"}, {"created_unix": "now"}, {"created_unix": True}, {"created_unix": -1}):
            self.record(30, **changes)
            self.assertTrue(self.cleanup("--apply", expect=3).startswith("REFUSED"))
        self.record(30)
        previous = self.runtimes / runtime("previous")
        os.chmod(previous, 0o755)
        (previous / "export.json").unlink()
        self.assertIn("不存在或已損壞", self.cleanup("--apply", expect=3))
        previous.rename(self.home / "moved")
        self.assertIn("不存在或已損壞", self.cleanup("--apply", expect=3))
        (self.home / "moved").rename(previous)
        (previous / "export.json").write_text(json.dumps({"Id": ids["previous"]}))
        (self.home / "record.json").unlink()
        self.assertIn("無法確認退回目標", self.cleanup("--apply"))
        (self.runtimes / "current").unlink()
        self.cleanup("--apply", expect=3)
        self.assertEqual((self.left(), self.images()), (order, order))

    def test_unknown_items_are_listed_but_kept(self):
        (self.runtimes / "notes").mkdir()
        fake = self.runtimes / "img-aaaaaaaaaaaaaaaa"
        fake.mkdir()
        (fake / "export.json").write_text(json.dumps({"Id": ids["old"]}))
        outside = self.home / "outside"
        outside.mkdir()
        (outside / "export.json").write_text(json.dumps({"Id": "sha256:" + "b" * 64}))
        os.chmod(outside, 0o555)
        (self.runtimes / "img-bbbbbbbbbbbbbbbb").symlink_to(outside)
        (self.runtimes / ".deleting-img-bbbbbbbbbbbbbbbb").symlink_to(outside)
        self.docker(old=["thala:1", "thala:stable"])
        out = self.cleanup("--apply")
        self.assertEqual(out.count("認不出來源"), 4, out)
        self.assertIn("有多個標籤", out)
        self.assertEqual(outside.stat().st_mode & 0o777, 0o555)
        self.assertTrue(all(path.exists() for path in (self.runtimes / "notes", fake, outside)))
        self.assertIn("old", self.images())

    def test_items_in_use_are_kept(self):
        old = self.runtimes / runtime("old")
        for command in (f"cd '{old}'; exec sleep 30", f"exec sleep 30 < '{old}/bin/tool'"):
            process = subprocess.Popen(["sh", "-c", command])
            try:
                time.sleep(0.3)
                self.assertIn(f"程序 {process.pid} 使用中", self.cleanup("--apply"))
            finally:
                process.kill()
                process.wait()
        self.docker(containers=[ids["old"]])
        self.assertIn("有容器使用", self.cleanup("--apply"))
        self.assertEqual((self.left(), self.images()), (order, order))

    def test_version_used_after_listing_is_kept_with_its_image(self):
        self.docker(user=str(self.runtimes / runtime("old")))
        self.assertIn("現在使用中", self.cleanup("--apply", expect=4))
        self.assertEqual((self.left(), self.images()), (order, order))

    def test_interrupted_removal_is_finished_next_time(self):
        os.chmod(self.runtimes / runtime("old"), 0o755)
        (self.runtimes / runtime("old")).rename(self.runtimes / f".deleting-{runtime('old')}")
        self.cleanup("--apply")
        self.assertEqual(sorted(path.name for path in self.runtimes.iterdir()), sorted([*map(runtime, order[1:]), "current"]))

    def test_leftover_of_a_version_exported_again_does_not_affect_it(self):
        leftover = self.runtimes / f".deleting-{runtime('previous')}"
        (leftover / "bin").mkdir(parents=True)
        self.cleanup("--apply")
        self.assertFalse(leftover.exists())
        self.assertEqual((self.left(), self.images()), (order[1:], order[1:]))

    def test_nothing_is_removed_when_it_cannot_be_recorded(self):
        self.assertIn("沒有刪除任何項目", self.cleanup("--apply", "--log", self.home, expect=4))
        self.assertEqual((self.left(), self.images()), (order, order))
        self.assertIn("No space left", self.cleanup("--apply", "--log", "/dev/full", expect=4))
        self.assertEqual((self.left(), self.images()), (order, order))

    def test_nothing_is_removed_when_images_cannot_be_checked(self):
        self.docker(down=True)
        for extra in ((), ("--apply",)):
            self.assertTrue(self.cleanup(*extra, expect=4).startswith("FAILED 無法查詢版本或映像"))
        self.assertEqual(self.left(), order)

    def test_failed_image_removal_keeps_the_version_for_a_retry(self):
        self.docker(stuck=True)
        self.assertTrue(self.cleanup("--apply", expect=4).startswith("FAILED 有 1 個版本"))
        self.assertEqual((self.left(), self.images()), (order, order))
        self.assertEqual(len((self.home / "log").read_text().splitlines()), 1)
        self.docker()
        self.cleanup("--apply")
        self.assertEqual((self.left(), self.images()), (order[1:], order[1:]))

    def test_untagged_image_is_removed(self):
        self.docker(old=[])
        self.cleanup("--apply")
        self.assertEqual((self.left(), self.images()), (order[1:], order[1:]))

    def test_version_without_image_is_still_removed(self):
        self.docker(old=[])
        state = json.loads((self.home / "docker.json").read_text())
        state["images"] = [image for image in state["images"] if image["Id"] != ids["old"]]
        (self.home / "docker.json").write_text(json.dumps(state))
        self.cleanup("--apply")
        self.assertEqual(self.left(), order[1:])


if __name__ == "__main__":
    unittest.main()
