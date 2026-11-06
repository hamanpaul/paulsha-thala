#!/usr/bin/env bash
# F-AUD1／F-AUD8〔root〕〔真容器〕：交 WP18，以本工作樹建出的 image 實跑。
# 不需憑證、不啟動 agent／daemon；只用暫存資料與隔離容器，驗 host→Core 的真 UID 邊界。
set -euo pipefail
if (( EUID != 0 || $# != 1 )); then
  echo 'usage (root required): bash docker/tests/m5_ops_stdin.sh CI_RELEASE_IMAGE' >&2
  exit 2
fi
image="$1"
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
fixture_root="$(mktemp -d)"
container=""
cleanup() {
  if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null 2>&1 || true; fi
  rm -rf -- "$fixture_root"
}
trap cleanup EXIT
chmod 0700 "$fixture_root"
export DOCKER_CONFIG="$fixture_root/docker"
mkdir -m 0700 "$DOCKER_CONFIG" "$fixture_root/home"

# 只用 repo 真實 migration 初始化空白測試庫；不讀取 host 的任何 Thala 狀態。
python3 - "$repo_root" "$fixture_root/state.db" <<'PY'
import pathlib
import sqlite3
import sys

with sqlite3.connect(sys.argv[2]) as db:
    for migration in sorted((pathlib.Path(sys.argv[1]) / 'crates/thala-store/migrations').glob('*.sql')):
        db.executescript(migration.read_text())
        db.execute(f'PRAGMA user_version = {int(migration.name.split("_")[0])}')
    assert not db.execute('PRAGMA foreign_key_check').fetchall()
PY

container="$(docker run -d --rm --read-only --network none --cap-drop=ALL \
  --security-opt=no-new-privileges --tmpfs /state:rw,nosuid,nodev,uid=23003,gid=23003,mode=0700 \
  --entrypoint sleep "$image" infinity)"
core_uid="$(docker exec --user thala-core "$container" id -u)"
[[ "$core_uid" == 23003 && "$core_uid" != "$EUID" ]]
docker exec -i --user thala-core "$container" sh -c 'umask 077; cat > /state/state.db' \
  < "$fixture_root/state.db"
host_root="$fixture_root/host"
mkdir -m 0700 "$host_root"
ctl="$repo_root/scripts/container/thala-ctl"
run_ctl() {
  env -i PATH="$PATH" HOME="$fixture_root/home" DOCKER_CONFIG="$DOCKER_CONFIG" \
    THALA_HOST_ROOT="$host_root" THALA_CONTAINER="$container" "$ctl" "$@"
}

# 用真 hook 留下並簽收一筆操作；不讀寫真實憑證或 skills。
run_ctl sync-skills --help > "$fixture_root/hook-output"
ops="$host_root/audit/ops.jsonl"
[[ "$(stat -c '%a' "$ops")" == 600 ]]
[[ "$(stat -c '%a' "$host_root/audit")" == 700 ]]
[[ "$(stat -c '%u' "$ops")" != "$core_uid" ]]
op_id="$(python3 - "$ops" <<'PY'
import json
import sys
with open(sys.argv[1]) as source:
    print(json.loads(source.readline())['op_id'])
PY
)"
run_ctl exec intervene unclassified > "$fixture_root/import-output"
grep -F -- "$op_id" "$fixture_root/import-output"

# Core 可收 stdin；Core 與租約 agent 均無原檔路徑，agent 也不能讀 Core state。
for uid in thala-core 24100; do
  docker exec --user "$uid" "$container" sh -c 'test ! -e /audit && test ! -r /audit/ops.jsonl'
done
docker exec --user 24100 "$container" sh -c 'test ! -r /state/state.db'
docker inspect --format '{{json .Mounts}}' "$container" | python3 -c '
import json, sys
assert not any("/audit" in m.get("Source", "") or "/audit" in m["Destination"] for m in json.load(sys.stdin))
'

for input in /dev/null "$fixture_root/bad-input"; do
  printf 'not-json\n' > "$fixture_root/bad-input"
  status=0
  docker exec -i --user thala-core -e THALA_CONFIG=/opt/thala/daemon.default.json \
    "$container" thala intervene unclassified < "$input" \
    > "$fixture_root/rejected-output" 2>&1 || status=$?
  [[ "$status" == 3 ]] || { cat "$fixture_root/rejected-output"; exit 1; }
done
[[ "$(stat -c '%a' "$ops")" == 600 ]]
printf 'F-AUD1 F-AUD8 ROOT_CONTAINER_OK image=%s core_uid=%s host_uid=%s\n' "$image" "$core_uid" "$EUID"
