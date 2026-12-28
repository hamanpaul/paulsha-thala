set -euo pipefail
unset THALA_BUILD_SOURCE_TREE
export HOME=/root
umask 022
export PATH=/opt/rust/cargo/bin:/opt/node/bin:/opt/thala/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
install -d -o root -g root -m 0755 /opt/thala /opt/thala/bin
for exe in "$@"; do
  install -o root -g root -m 0555 "$CARGO_TARGET_DIR/debug/$exe" /opt/thala/bin/
done
for gid in 23003 23004; do
    role=jobs
    if [ "$gid" = 23003 ]; then role=core; fi
    getent group "$gid" >/dev/null || groupadd --gid "$gid" "thala-test-$role"
done
useradd --uid 23001 --gid 23004 --no-create-home --shell /usr/sbin/nologin thala-test-builder
useradd --uid 23002 --gid 23004 --no-create-home --shell /usr/sbin/nologin thala-test-reviewer
getent passwd 23003 >/dev/null || useradd --uid 23003 --gid 23003 --no-create-home --shell /usr/sbin/nologin thala-test-core
for uid in 23010 23011 23012 24000 24001 24100 24101 24200 24201 24300 24301; do
  getent group "$uid" >/dev/null || groupadd --gid "$uid" "thala-test-$uid"
  getent passwd "$uid" >/dev/null || useradd --uid "$uid" --gid "$uid" --no-create-home --shell /usr/sbin/nologin "thala-test-$uid"
  test "$(id -g "$uid")" = "$uid"
done
# 容器內工具鏈與編譯時的絕對位置對應。
if ! test -x "$HOST_CARGO"; then
    mkdir -p "$(dirname "$HOST_CARGO")"
    ln -s "$(rustup which cargo)" "$HOST_CARGO"
fi
rustc --version
cargo --version
cd /tmp
set +e
