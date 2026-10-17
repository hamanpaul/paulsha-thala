thala_ctl_seed_repo() {
  local if_same=0 source=""
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK seed-repo <url|bundle> [--if-same]\n'
        return 0
        ;;
      --if-same) if_same=1 ;;
      --*) thala_ctl_usage "seed-repo 未知參數 $1" ;;
      *)
        if [[ -n "$source" ]]; then
          thala_ctl_usage "seed-repo 只接受一個來源"
        fi
        source="$1"
        ;;
    esac
    shift
  done
  [[ -n "$source" ]] || thala_ctl_usage "seed-repo 需要 url 或 bundle"
  thala_ctl_require THALA_IMAGE
  thala_ctl_require THALA_HOST_ROOT
  docker volume inspect thala-git >/dev/null 2>&1 || thala_ctl_refused "git volume 不存在"
  thala_ctl_stable_dir "$THALA_HOST_ROOT/config"
  local bundle=0
  local -a mounts=(--mount type=volume,src=thala-git,dst=/git
    --mount "type=bind,src=${THALA_HOST_ROOT}/config,dst=/etc/thala,readonly")
  local -a net=()
  if [[ -f "$source" ]]; then
    bundle=1
    source="$(realpath -- "$source")"
    mounts+=(--mount "type=bind,src=${source},dst=/bundle,readonly")
    net=(--network none)
  elif [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
    net=(--network "$THALA_DOCKER_NETWORK")
  fi
  local out="" status=0
  out="$(docker run --rm -i --entrypoint python3 "${net[@]+"${net[@]}"}" "${mounts[@]}" "$THALA_IMAGE" - "$if_same" "$bundle" "$source" 2>&1 <<'PYTHON'
import json, os, pathlib, subprocess, sys

def git(*args):
    return subprocess.check_output(["git", *map(str, args)], stderr=subprocess.STDOUT, text=True).strip()

config_path = pathlib.Path("/etc/thala/daemon.json")
if not config_path.is_file():
    config_path = pathlib.Path("/opt/thala/daemon.default.json")
config = json.loads(config_path.read_text())
dest = pathlib.Path(config["repo_dir"])
base = pathlib.Path("/git")
if not dest.is_absolute() or ".." in dest.parts or dest == base or base not in dest.parents:
    raise SystemExit(3)
for parent in [*reversed(dest.parents), dest]:
    if parent.is_symlink():
        raise SystemExit(3)
uid, gid = config["core_uid"]
remote = "/bundle" if sys.argv[2] == "1" else sys.argv[3]
# A bundle's sorted first ref is not necessarily HEAD. Never guess when HEAD is absent.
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
    print(f"repo={dest} SAME")
    raise SystemExit(0)
dest.parent.mkdir(parents=True, exist_ok=True)
git("clone", "--no-hardlinks", "--", remote, dest)
if git("-c", f"safe.directory={dest}", "-C", dest, "rev-parse", "HEAD") != wanted[0]:
    raise SystemExit(3)
# Core owns the complete clone, including .git. Do not follow worktree symlinks.
for directory, directories, files in os.walk(dest, followlinks=False):
    os.chown(directory, uid, gid, follow_symlinks=False)
    os.chmod(directory, 0o755)
    for name in directories + files:
        path = pathlib.Path(directory) / name
        os.chown(path, uid, gid, follow_symlinks=False)
        if path.is_symlink():
            continue
        if path.is_file() and (dest / ".git/objects") in path.parents:
            path.chmod(0o444)
        elif path.is_file() and (dest / ".git") in path.parents:
            path.chmod(0o644)
print(f"repo={dest} CLONED")
PYTHON
)" || status=$?
  if (( status == 3 )); then
    thala_ctl_refused "repo 已存在且 HEAD 不同"
  fi
  if (( status != 0 )); then
    thala_ctl_failed "seed-repo 失敗"
  fi
  thala_ctl_ok "$out"
}
