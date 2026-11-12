#!/usr/bin/env bash
# Invoked only by ci-test, in a disposable writable mount of test-builder.
# Both binaries keep test-support; neither can enter prod or ci-release.
set -euo pipefail
cd /tmp/m5-injection-build
export CARGO_HOME=/tmp/m5-injection-cargo
export CARGO_TARGET_DIR=/tmp/m5-injection-build/target/test-support
mkdir -p "$CARGO_HOME"
cp -a /tmp/m5-injection-registry "$CARGO_HOME/registry"
chmod -R u+w "$CARGO_HOME"
cargo build --offline --release --locked -p thala-daemon --features test-support --bin thala-fake-legacy
install -m 0555 "$CARGO_TARGET_DIR/release/thala-fake-legacy" /usr/local/libexec/thala-fake-legacy
# Same second-build precedent as wp14.py: different source tree, schema 6.
# The test-support feature registers fixture schema 7, which a frozen schema-6
# database must reject; the injected upgrade candidate must use the release
# migration set while keeping a distinct source-tree identity.
printf '\n// M5 INJ-08 compatible second Core build.\n' >> crates/thala-daemon/src/bin/thala-core.rs
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
git init -q
# build context 由 docker/Dockerfile.dockerignore 篩過（例如不含 docs/），只加入實際存在的路徑
for path in Cargo.toml Cargo.lock rust-toolchain.toml crates docs scripts docker; do
  if [ -e "$path" ]; then git add -- "$path"; fi
done
THALA_BUILD_SOURCE_TREE="$(git write-tree)"
export THALA_BUILD_SOURCE_TREE
export CARGO_TARGET_DIR=/tmp/m5-injection-build/target/schema6
cargo build --offline --release --locked -p thala-daemon --bin thala-core
install -m 0555 "$CARGO_TARGET_DIR/release/thala-core" /usr/local/libexec/m5-inj-core
rm -rf "$CARGO_HOME"
