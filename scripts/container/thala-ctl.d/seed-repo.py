import json, os, pathlib, subprocess, sys

def git(*args):
    return subprocess.check_output(["git", *map(str, args)], stderr=subprocess.STDOUT, text=True).strip()

def disable_maintenance(dest):
    git("-C", dest, "config", "gc.auto", "0")
    git("-C", dest, "config", "maintenance.auto", "false")

direct = len(sys.argv) > 4
config_path = pathlib.Path(sys.argv[4] if direct else "/etc/thala/daemon.json")
if not direct and not config_path.is_file():
    config_path = pathlib.Path("/opt/thala/daemon.default.json")
config = json.loads(config_path.read_text())
dest = pathlib.Path(config["repo_dir"])
base = pathlib.Path("/git")
if not dest.is_absolute() or ".." in dest.parts or (not direct and (dest == base or base not in dest.parents)):
    raise SystemExit(3)
for parent in [*reversed(dest.parents), dest]:
    if parent.is_symlink():
        raise SystemExit(3)
if not direct:
    uid, gid = config["core_uid"]
remote = "/bundle" if not direct and sys.argv[2] == "1" else sys.argv[3]
# bundle 的第一個 ref 不一定是 HEAD；不可猜測。
refs = git("bundle", "list-heads", remote, "HEAD") if sys.argv[2] == "1" else git("ls-remote", remote, "HEAD")
wanted = [line.split()[0] for line in refs.splitlines() if line.split()[1:] == ["HEAD"]]
if len(wanted) != 1:
    raise SystemExit(3)
if dest.exists() and any(dest.iterdir()):
    if sys.argv[1] != "1" or not (dest / ".git").is_dir() or (dest / ".git").is_symlink():
        raise SystemExit(3)
    existing = git("-c", f"safe.directory={dest}", "-C", dest, "rev-parse", "HEAD")
    if existing != wanted[0]:
        raise SystemExit(3)
    if direct:
        disable_maintenance(dest)
    print(f"repo={dest} SAME")
    raise SystemExit(0)
dest.parent.mkdir(parents=True, exist_ok=True)
git("clone", "--no-hardlinks", "--", remote, dest)
if git("-c", f"safe.directory={dest}", "-C", dest, "rev-parse", "HEAD") != wanted[0]:
    raise SystemExit(3)
# clone 只建立 HEAD 的本機分支；把來源其餘分支建立為同名本機分支（HEAD 分支不變）。
prefix = "refs/remotes/origin/"
for line in git("-C", dest, "for-each-ref", "--format=%(refname) %(objectname)", prefix).splitlines():
    ref, sha = line.split()
    name = ref[len(prefix):]
    if name == "HEAD":
        continue
    if subprocess.run(["git", "-C", str(dest), "show-ref", "--verify", "--quiet", f"refs/heads/{name}"]).returncode != 0:
        git("-C", dest, "update-ref", f"refs/heads/{name}", sha)
if direct:
    disable_maintenance(dest)
# 不追蹤工作樹中的符號連結。
for directory, directories, files in os.walk(dest, followlinks=False):
    if not direct:
        os.chown(directory, uid, gid, follow_symlinks=False)
    os.chmod(directory, 0o755)
    for name in directories + files:
        path = pathlib.Path(directory) / name
        if not direct:
            os.chown(path, uid, gid, follow_symlinks=False)
        if path.is_symlink():
            continue
        if path.is_file() and (dest / ".git/objects") in path.parents:
            path.chmod(0o444)
        elif path.is_file() and (dest / ".git") in path.parents:
            path.chmod(0o644)
print(f"repo={dest} CLONED")
