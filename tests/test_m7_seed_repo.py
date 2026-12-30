"""以同一個暫存部署的兩個 Git repo 驗證種入與目錄配置。"""

import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest


CTL = Path(__file__).resolve().parents[1] / "scripts/container/thala-ctl"
SCRIPTS = CTL.with_name("thala-ctl.d")


class SeedRepo(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = self.root / "daemon.json"
        self.alpha = self.root / "git/repo"
        self.beta = self.root / "git/team/beta"
        self.env = {
            "HOME": tmp.name,
            "PATH": f"{tmp.name}/bin:/usr/bin:/bin",
            "GIT_CONFIG_NOSYSTEM": "1",
            "THALA_DEPLOYMENT": "direct",
            "THALA_HOST_ROOT": tmp.name,
            "THALA_DIRECT_CONFIG": str(self.config),
            "THALA_DIRECT_RUN_DIR": str(self.root / "run"),
            "THALA_DIRECT_RUNTIMES": str(self.root / "runtimes"),
            "THALA_DIRECT_UNIT": "thala-fixture.service",
        }
        (self.root / "bin").mkdir()
        self.stub("systemctl", "exit 99")
        self.stub("docker", "exit 99")

    def stub(self, name, script):
        command = self.root / "bin" / name
        command.write_text("#!/bin/sh\nset -eu\n" + script + "\n")
        command.chmod(0o755)

    def command(self, *args, status=0):
        result = subprocess.run(args, cwd=self.root, env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, status, (result.stdout, result.stderr))
        return result.stdout.strip()

    def source(self, name):
        src = self.root / name
        self.command("git", "init", "-q", "-b", "main", src)
        self.command("git", "-C", src, "-c", "user.name=Fixture", "-c",
                     "user.email=fixture@example.invalid", "commit", "-qm", name, "--allow-empty")
        return src

    def head(self, repo):
        return self.command("git", "-C", repo, "rev-parse", "HEAD")

    def seed(self, *args, status=0):
        message = self.command("bash", CTL, "seed-repo", *args, status=status)
        self.assertTrue(message.startswith({0: "OK ", 2: "FAILED ", 3: "REFUSED "}[status]), message)
        return message

    def register(self, *, first="alpha", second="team/beta", other=None, **extra):
        entries = [{"repo_id": first, "repo_dir": str(self.alpha)},
                   {"repo_id": second, "repo_dir": str(other or self.beta)}]
        self.config.write_text(json.dumps({"repos": entries, **extra}))

    def test_upgrade_and_select_each_repo(self):
        alpha = self.source("old")
        beta = self.source("new")
        self.config.write_text(json.dumps({"repo_id": "alpha", "repo_dir": str(self.alpha)}))
        self.assertIn("CLONED", self.seed(alpha))
        old_head = self.head(self.alpha)
        self.assertEqual(old_head, self.head(alpha))
        self.assertNotEqual(old_head, self.head(beta))
        self.register(repo_id="", forge=None)
        for bad in [(), ("--repo", "missing"), ("--repo", "TEAM/BETA")]:
            self.seed(beta, *bad, status=3)
        self.assertFalse(self.beta.exists())
        self.assertIn("CLONED", self.seed("--repo", "team/beta", beta))
        self.assertEqual(self.head(self.beta), self.head(beta))
        self.assertIn("SAME", self.seed(alpha, "--repo", "alpha", "--if-same"))
        self.seed(beta, "--repo", "alpha", "--if-same", status=3)
        self.assertEqual(self.head(self.alpha), old_head)
        self.assertEqual(self.head(self.beta), self.head(beta))

    def test_refuse_unsafe_or_ambiguous_layout_before_writing(self):
        src = self.source("new")
        (self.root / "link").symlink_to(self.root, target_is_directory=True)
        for other in [self.alpha, self.alpha / "child", self.alpha.parent,
                      self.root / "link/escape", self.root / "x/../escape", "relative"]:
            with self.subTest(other=other):
                self.register(other=other)
                self.seed(src, "--repo", "team/beta", status=3)
        for invalid in ["alpha", "ALPHA", "alpha/child", "../escape", "a/b/c", "b/.git", "name."]:
            with self.subTest(repo=invalid):
                self.register(second=invalid)
                self.seed(src, "--repo", "alpha", status=3)
        self.register(repo_dir=str(self.alpha))
        self.seed(src, "--repo", "alpha", status=3)
        self.assertFalse(self.alpha.exists())
        self.assertFalse(self.beta.exists())
        self.assertFalse((self.root / "escape").exists())

    def test_refuse_worktree_or_isolation_overlap_before_writing(self):
        src = self.source("new")
        for key in ("worktree_root", "isolation_root"):
            for root in (self.beta, self.beta.parent, self.beta / "claim", self.beta.with_name("BETA")):
                self.register(paths={key: str(root)})
                # 即使選擇未重疊的第一個 repo，也要先拒絕整份清單。
                for repo in ("team/beta", "alpha"):
                    with self.subTest(key=key, root=root, repo=repo):
                        self.seed(src, "--repo", repo, status=3)
                        self.assertFalse(self.alpha.parent.exists())

        self.register(paths={"worktree_root": str(self.beta.with_name("beta-worktrees")),
                             "isolation_root": str(self.beta.with_name("beta-isolation"))})
        self.assertIn("CLONED", self.seed(src, "--repo", "team/beta"))

    def test_refuse_managed_paths_before_seeding_any_repo(self):
        src = self.source("new")
        for key in ("state_dir", "state_db", "runtime_root", "job_home_root", "skill_mount_root",
                    "skill_cache_root", "release_root", "credential_source_dir", "credential_cache_dir",
                    "candidate_test_root", "job_tmp_root", "attempt_objects_root", "release_probe_root",
                    "import_quarantine_root", "monitor_endpoint"):
            self.register(paths={key: str(self.beta)})
            self.seed(src, "--repo", "alpha", status=3)
            self.assertFalse(self.alpha.parent.exists(), key)
        for path in (self.beta.parent, self.beta / "child", self.beta.with_name("BETA")):
            self.register(paths={"state_dir": str(path)})
            self.seed(src, "--repo", "team/beta", status=3)
            self.assertFalse(self.alpha.parent.exists())
        self.register(managed_release=True, paths={"credential_source_dir": str(self.beta.parent),
                                                  "credential_source_home": str(self.beta.parent)})
        self.command("python3", "-I", SCRIPTS / "seed-repo.py", "--direct-paths", self.config, status=7)
        self.assertFalse(self.alpha.parent.exists())
        self.register(paths={"state_dir": str(self.beta.with_name("beta-data")),
                             "credential_source_home": str(self.root)})
        self.assertIn("CLONED", self.seed(src, "--repo", "team/beta"))

    def test_refuse_managed_aliases_in_both_directions_before_writing(self):
        src = self.source("new")
        self.beta.parent.mkdir(parents=True)
        alias = self.root / "alias"
        alias.symlink_to(self.beta.parent, target_is_directory=True)
        self.register(paths={"state_db": str(alias / "beta/store.sqlite")})
        self.seed(src, "--repo", "alpha", status=3)
        self.register(other=alias / "cache/new",
                      paths={"credential_cache_dir": str(self.beta.parent / "cache")})
        self.seed(src, "--repo", "alpha", status=3)
        self.register(monitor_consumer={"endpoint": str(alias / "beta/consumer.sock"), "gid": 33})
        self.seed(src, "--repo", "alpha", status=3)
        self.assertFalse(self.alpha.exists())
        self.assertFalse(self.beta.exists())

    def test_invalid_target_and_shared_git_objects_are_refused(self):
        src = self.source("old")
        self.register()
        config = json.loads(self.config.read_text())
        config["repos"][1]["target_branch"] = "  "
        self.config.write_text(json.dumps(config))
        self.seed(src, "--repo", "team/beta", status=3)
        self.assertFalse(self.beta.exists())

        self.register()
        self.command("git", "clone", "-q", "--shared", src, self.alpha)
        self.assertTrue((self.alpha / ".git/objects/info/alternates").is_file())
        self.seed(src, "--repo", "alpha", "--if-same", status=3)
        self.assertEqual(self.head(self.alpha), self.head(src))

    def test_git_control_alias_blocks_only_the_linked_checkout_before_writing(self):
        src = self.source("new")
        self.register()
        for repo in ("alpha", "team/beta"):
            self.seed(src, "--repo", repo)
        self.command("git", "-C", self.beta, "config", "gc.auto", "17")
        saved = self.root / "saved-control-dir"
        for relative in ("refs/heads", "refs", "refs/heads/thala", "refs/thala",
                         "refs/thala/candidates", "refs/thala/ship", "logs", "logs/refs/heads",
                         "worktrees", "objects/info", "objects/pack"):
            target = self.alpha / ".git" / relative
            link = self.beta / ".git" / relative
            target.mkdir(parents=True, exist_ok=True)
            link.parent.mkdir(parents=True, exist_ok=True)
            if link.exists():
                link.rename(saved)
            link.symlink_to(target, target_is_directory=True)
            with self.subTest(directory=relative):
                self.seed(src, "--repo", "team/beta", "--if-same", status=3)
                paths = self.command("python3", "-I", SCRIPTS / "seed-repo.py",
                                     "--direct-paths", self.config)
                self.assertEqual(paths, str(self.alpha))
                self.assertEqual(self.command("git", "-C", self.beta, "config", "gc.auto"), "17")
                self.assertIn("SAME", self.seed(src, "--repo", "alpha", "--if-same"))
            link.unlink()
            if saved.exists():
                saved.rename(link)
        self.assertIn("SAME", self.seed(src, "--repo", "team/beta", "--if-same"))
        self.assertEqual(self.head(self.alpha), self.head(src))

    def test_direct_boot_and_disk_guard_include_both_checkouts(self):
        paths = {key: str(self.root / key) for key in
                 ("state_dir", "runtime_root", "release_root", "credential_source_dir")}
        self.register(paths=paths)
        runtime = self.root / "runtimes"
        runtime.mkdir()
        (runtime / "current").symlink_to("fixture")
        self.stub("systemctl", 'test "$*" = "--user cat thala-fixture.service"')
        self.stub("findmnt", 'for path do :; done; test -d "$path"; echo "$path"')
        mounted = self.command("bash", "-euc", """
            source "$1/common.sh"
            source "$1/direct.sh"
            source "$1/up.sh"
            thala_ctl_direct_up_bootstrap
            thala_ctl_disk_paths
        """, "fixture", SCRIPTS)
        self.assertIn(str(self.alpha), mounted.splitlines())
        self.assertIn(str(self.beta), mounted.splitlines())
        for dest in (self.alpha, self.beta):
            self.assertEqual(dest.stat().st_mode & 0o777, 0o700)

    def test_container_forwards_selector_and_keeps_single_git_volume(self):
        self.env.update(THALA_DEPLOYMENT="container", THALA_IMAGE="fixture")
        self.stub("docker", """
            if test "$1" = volume; then exit 0; fi
            test "$1" = run
            printf '%s\\n' "$@" > "$HOME/args"
            cat > "$HOME/program"
            echo 'repo=/git/team/beta CLONED'
        """)
        self.seed("--repo", "team/beta", "https://example.invalid/beta")
        argv = (self.root / "args").read_text().splitlines()
        self.assertIn("team/beta", argv)
        self.assertEqual(argv.count("type=volume,src=thala-git,dst=/git"), 1)
        self.assertEqual((self.root / "program").read_bytes(), (SCRIPTS / "seed-repo.py").read_bytes())
