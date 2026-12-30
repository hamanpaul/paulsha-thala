import json, os, pathlib, re, subprocess, sys

def git(*args):
    return subprocess.check_output(["git", *map(str, args)], stderr=subprocess.STDOUT, text=True).strip()

def disable_maintenance(dest):
    git("-C", dest, "config", "gc.auto", "0")
    git("-C", dest, "config", "maintenance.auto", "false")

def source_heads(remote, bundle):
    refs = git("bundle", "list-heads", remote) if bundle else git("ls-remote", "--", remote)
    return {name: oid for oid, name in map(str.split, refs.splitlines())
            if name == "HEAD" or name.startswith("refs/heads/")}

def compare_heads(dest, expected):
    # 受管分支由 CAS 前進，index 與工作檔可能停在較早的版本。
    actual = {name: oid for oid, name in map(str.split, git(
        "-C", dest, "for-each-ref", "--format=%(objectname) %(refname)", "refs/heads").splitlines())}
    actual["HEAD"] = git("-C", dest, "rev-parse", "--verify", "HEAD^{commit}")
    differences = [f"{ref} 來源={expected.get(ref, '缺少')} checkout={actual.get(ref, '缺少')}"
                   for ref in sorted(expected.keys() | actual.keys()) if actual.get(ref) != expected.get(ref)]
    if differences:
        print("來源與 checkout 不符", *differences, sep="\n")
        raise SystemExit(3)

def overlaps(a, b):
    return a == b or a in b.parents or b in a.parents

def resolved_path(path):
    # 與 Rust canonicalize_allow_missing 相同，僅解析現存的上層，不建立任何目錄。
    current = path.absolute()
    missing = []
    while True:
        try:
            current.lstat()
            break
        except FileNotFoundError:
            if current == current.parent or current.name == "..":
                raise
            missing.append(current.name)
            current = current.parent
    return pathlib.Path(str(current.resolve(strict=True).joinpath(*reversed(missing))).lower())

def managed_paths(config):
    # 與 DaemonConfig.managed_paths、load_config 的 Local 預設值同步。
    paths = config.get("paths", {})
    if not isinstance(paths, dict):
        raise SystemExit(7)
    local = config.get("deployment", "local") == "local"
    roots = {
        "release_root": "/releases", "candidate_test_root": "/claim/candidate-test",
        "attempt_objects_root": "/claim/attempt-objects", "release_probe_root": "/claim/release-probe",
        "import_quarantine_root": "/git/.thala-import", "job_tmp_root": "/claim/tmp",
        "credential_cache_dir": "/run/thala/cred", "credential_source_dir": "/run/thala-cred-src",
    }
    for key in (*roots, "state_dir", "state_db", "runtime_root", "worktree_root", "isolation_root",
                "job_home_root", "skill_mount_root", "skill_cache_root", "monitor_endpoint"):
        if key in paths:
            roots[key] = paths[key]
    if local:
        if roots["credential_source_dir"] == "/run/thala-cred-src":
            roots["credential_source_dir"] = paths.get("credential_source_home")
        if not config.get("managed_release") and roots["credential_source_dir"] == paths.get("credential_source_home"):
            del roots["credential_source_dir"]
        for key, default, child in (("credential_cache_dir", "/run/thala/cred", "cred-cache"),
                                    ("job_tmp_root", "/claim/tmp", "tmp")):
            if roots[key] == default:
                if "state_dir" in paths:
                    roots[key] = os.path.join(paths["state_dir"], child)
                else:
                    del roots[key]
    if config.get("monitor_consumer") is not None:
        roots["consumer"] = config["monitor_consumer"]["endpoint"]
    reserved = set()
    for root in roots.values():
        if not isinstance(root, str) or not root.strip():
            raise SystemExit(7)
        reserved.add(pathlib.Path(root.lower()))
        reserved.add(resolved_path(pathlib.Path(root)))
    return reserved

def repo_dirs(config, direct):
    # 舊的 repo_id 可省略，沿用原目錄。清單模式先核對全部登記，再選擇要種入的 repo。
    listed = "repos" in config
    entries = config.get("repos", [config])
    if not isinstance(entries, list) or not entries:
        raise SystemExit(7)
    if listed and (config.get("repo_id", "") != "" or config.get("repo_dir", "") != ""
                   or config.get("forge") is not None):
        raise SystemExit(7)
    try:
        reserved = managed_paths(config) if listed else set()
    except (KeyError, OSError, RuntimeError, TypeError, ValueError):
        raise SystemExit(7)
    registered = []
    result = {}
    for entry in entries:
        if not isinstance(entry, dict):
            raise SystemExit(7)
        name, raw = entry.get("repo_id", ""), entry.get("repo_dir")
        if not isinstance(raw, str) or any(c in raw for c in "\r\n\0"):
            raise SystemExit(7)
        dest = pathlib.Path(raw)
        if not dest.is_absolute() or ".." in dest.parts or (not direct and pathlib.Path("/git") not in dest.parents):
            raise SystemExit(7)
        if listed:
            branch = entry.get("target_branch")
            if (not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)?", name)
                    or any(part == ".git" or part.endswith(".") for part in name.lower().split("/"))
                    or (branch is not None and (not isinstance(branch, str) or not branch.strip()))
                    or entry.keys() - {"repo_id", "repo_dir", "target_branch", "forge"}
                    or dest == dest.parent or raw.startswith("//")):
                raise SystemExit(7)
            repo_id = pathlib.Path(name.lower())
            directory = pathlib.Path(raw.lower())
            try:
                resolved = resolved_path(dest)
            except (OSError, RuntimeError):
                # 讀不到的 checkout 由 isolated 個別拒絕。
                resolved = directory
            if (any(overlaps(directory, path) or overlaps(resolved, path) for path in reserved)
                    or any(overlaps(directory, path) for path in registered)
                    or any(overlaps(repo_id, pathlib.Path(old.lower())) for old in result)):
                raise SystemExit(7)
            registered.append(directory)
        result[name] = dest
    return result

def isolated(dest, listed):
    # 登記衝突一律拒絕。實體目錄故障只影響該 checkout。
    try:
        if any(path.is_symlink() for path in (*reversed(dest.parents), dest)):
            return False
        if not listed:
            return True
        if dest.exists() and (not dest.is_dir() or not os.access(dest, os.R_OK | os.X_OK)):
            return False
        meta = dest / ".git"
        # 與 DaemonConfig.scoped_repo 同步，逐層核對 Git 會寫入的控制目錄。
        for relative in (".", "objects", "objects/info", "objects/pack", "worktrees",
                         "refs", "refs/heads", "refs/heads/thala", "refs/thala",
                         "refs/thala/candidates", "refs/thala/ship", "logs", "logs/refs",
                         "logs/refs/heads", "logs/refs/heads/thala", "logs/refs/thala",
                         "logs/refs/thala/candidates", "logs/refs/thala/ship"):
            path = meta / relative
            if path.is_symlink() or (path.exists() and not path.is_dir()):
                return False
        return not any(path.is_symlink() or path.exists()
                       for path in (meta / "commondir", meta / "objects/info/alternates"))
    except (PermissionError, NotADirectoryError):
        return False

if sys.argv[1] == "--direct-paths":
    config = json.loads(pathlib.Path(sys.argv[2]).read_text(encoding="utf-8"))
    listed = "repos" in config
    for name, directory in repo_dirs(config, True).items():
        if not isolated(directory, listed):
            if not listed:
                raise SystemExit(7)
            print(f"repo={name} 目錄無法使用，略過", file=sys.stderr)
            continue
        # 首次啟動需要建立目錄。日常取樣只交給 findmnt 已存在的 checkout。
        if listed and "--disk" in sys.argv[3:] and not directory.is_dir():
            continue
        print(directory)
    raise SystemExit(0)

direct = len(sys.argv) > 4 and bool(sys.argv[4])
config_path = pathlib.Path(sys.argv[4] if direct else "/etc/thala/daemon.json")
if not direct and not config_path.is_file():
    config_path = pathlib.Path("/opt/thala/daemon.default.json")
online = sys.argv[1] in ("--prepare", "--verify")
config = json.load(sys.stdin) if online else json.loads(config_path.read_text(encoding="utf-8"))
repos = repo_dirs(config, direct)
selected = sys.argv[5] if len(sys.argv) > 5 else ""
if not selected and len(repos) == 1:
    selected = next(iter(repos))
if selected not in repos:
    raise SystemExit(6)
dest = repos[selected]
if not all(isolated(path, "repos" in config) for path in ([dest] if direct else repos.values())):
    raise SystemExit(7)
if "repos" in config:
    for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"):
        os.environ.pop(key, None)
if not direct:
    uid, gid = config["core_uid"]
remote = "/bundle" if not direct and sys.argv[2] == "1" else sys.argv[3]
# bundle 的第一個 ref 不一定是 HEAD；不可猜測。
if online:
    expected = source_heads(remote, sys.argv[2] == "1")
    if sys.argv[1] == "--verify":
        compare_heads(dest, expected)
        raise SystemExit(0)
    wanted = [expected["HEAD"]] if "HEAD" in expected else []
else:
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
# 本機 clone 會複製來源的 alternates。多 repo 透過 Git 傳輸，保留各自的物件庫。
clone_mode = "--no-local" if "repos" in config and sys.argv[2] != "1" else "--no-hardlinks"
git("clone", clone_mode, "--", remote, dest)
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
if online:
    compare_heads(dest, expected)
if direct:
    disable_maintenance(dest)
# 不追蹤工作樹中的符號連結。
for directory, directories, files in os.walk(dest, followlinks=False):
    if not direct:
        os.chown(directory, uid, gid, follow_symlinks=False)
    # 直接部署的清單模式與首次啟動建立的 checkout 根目錄權限一致。
    private_root = direct and "repos" in config and pathlib.Path(directory) == dest
    os.chmod(directory, 0o700 if private_root else 0o755)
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
