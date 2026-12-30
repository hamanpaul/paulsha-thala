"""直接部署逐個略過損壞的 checkout，仍檢查可用目錄所在的磁碟。"""
import json
import unittest

if __package__:
    from . import test_m7_seed_repo as seed
else:
    import test_m7_seed_repo as seed


class DirectRepoDisk(unittest.TestCase):
    def setUp(self):
        self.site = seed.SeedRepo()
        self.addCleanup(self.site.doCleanups)
        self.site.setUp()
        self.paths = {key: str(self.site.root / key) for key in
                      ("state_dir", "runtime_root", "release_root", "credential_source_dir")}
        for path in self.paths.values():
            seed.Path(path).mkdir(mode=0o700)
        self.site.register(paths=self.paths)
        self.site.stub("findmnt", 'for path do :; done; test -d "$path"; echo "$path"')

    def mounts(self, *, bootstrap=False, status=0):
        script = '''
            source "$1/common.sh"
            source "$1/direct.sh"
            source "$1/up.sh"
        '''
        if bootstrap:
            runtime = self.site.root / "runtimes"
            runtime.mkdir()
            (runtime / "current").symlink_to("fixture")
            self.site.stub("systemctl", 'test "$*" = "--user cat thala-fixture.service"')
            script += "thala_ctl_direct_up_bootstrap\n"
        script += "thala_ctl_disk_paths"
        return self.site.command("bash", "-euc", script, "fixture", seed.SCRIPTS, status=status).splitlines()

    def test_missing_checkout_does_not_block_other_disks_or_hide_mount_failure(self):
        site = self.site
        site.seed(site.source("old"), "--repo", "alpha")
        expected = [self.paths["state_dir"], str(site.alpha), self.paths["runtime_root"], self.paths["release_root"]]
        self.assertEqual(self.mounts(), expected)
        self.assertFalse(site.beta.exists())
        site.stub("findmnt", 'for path do :; done; test "$path" != "$HOME/git/repo"; echo "$path"')
        self.mounts(status=1)

    def test_bootstrap_after_first_seed_can_prepare_missing_second_checkout(self):
        site = self.site
        # 舊單 repo 種入的 checkout 為 0755，轉成清單時要保留內容並收緊權限。
        site.config.write_text(json.dumps({"repo_id": "alpha", "repo_dir": str(site.alpha)}))
        site.seed(site.source("prior"))
        self.assertEqual(site.alpha.stat().st_mode & 0o777, 0o755)
        site.register(paths=self.paths)
        head = site.head(site.alpha)
        mounted = self.mounts(bootstrap=True)
        self.assertEqual(site.head(site.alpha), head)
        for repo in (site.alpha, site.beta):
            self.assertIn(str(repo), mounted)
            self.assertEqual(repo.stat().st_mode & 0o777, 0o700)

    def test_foreign_checkout_is_not_changed_and_does_not_block_beta(self):
        site = self.site
        site.alpha.mkdir(parents=True, mode=0o755)
        site.alpha.chmod(0o755)
        # 暫存目錄沒有其他 UID。只替換 alpha 的擁有者觀測，實際權限仍由核心處理。
        site.stub("python3", """if [ "${2-}" != - ] || [ "${3-}" != "$THALA_DIRECT_CONFIG" ]; then
            exec /usr/bin/python3 "$@"
        fi
        shift 2
        exec /usr/bin/python3 -I -c '
import os, stat, sys
original = os.fstat
alpha = os.stat(os.path.join(os.environ["HOME"], "git/repo"))
def observed(fd):
    info = original(fd)
    if not os.path.samestat(info, alpha):
        return info
    fields = list(info)
    fields[stat.ST_UID] += 1
    return os.stat_result(fields)
os.fstat = observed
exec(sys.stdin.read())
' "$@" """)
        self.mounts(bootstrap=True)
        self.assertEqual(site.alpha.stat().st_mode & 0o777, 0o755)
        self.assertEqual(site.beta.stat().st_mode & 0o777, 0o700)

    def test_shared_directory_permissions_still_block_bootstrap(self):
        seed.Path(self.paths["state_dir"]).chmod(0o755)
        self.mounts(bootstrap=True, status=3)
        self.assertFalse(self.site.alpha.exists())
        self.assertFalse(self.site.beta.exists())

    def test_invalid_checkout_isolated_during_bootstrap_and_seed(self):
        site = self.site
        site.beta.mkdir(mode=0o700, parents=True)
        (site.beta / ".git").write_text("gitdir: ../repo/.git\n")
        mounted = self.mounts(bootstrap=True)
        self.assertIn(str(site.alpha), mounted)
        self.assertNotIn(str(site.beta), mounted)
        src = site.source("healthy")
        site.seed(src, "--repo", "alpha")
        self.assertEqual(site.head(site.alpha), site.head(src))
        site.seed(src, "--repo", "team/beta", status=3)
        self.assertEqual((site.beta / ".git").read_text(), "gitdir: ../repo/.git\n")
        site.register(second="ALPHA", paths=self.paths)
        self.mounts(status=1)
