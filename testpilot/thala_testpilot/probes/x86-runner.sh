#!/bin/bash
# Cargo runner。需要 Git 和系統呼叫語意的測試使用完整來賓，其他沿用指定的 runner。
set -euo pipefail
test "$RUST_TEST_THREADS" = 2 && test "$PROPTEST_CASES" = 512
test -z "${THALA_TEST_SKIP_WALL_CLOCK:-}"
if [[ $# == 1 ]]; then
  name="${1##*/}"
  if ! grep -Fxq -- "${name%-*}" "$VM_PROBES/x86-targets.txt"; then
    exec "$VM_NATIVE" "$@"
  fi
fi
dir=$(mktemp -d "$VM_WORK/vm.XXXXXXXX")
trap 'rm -rf -- "$dir"' EXIT
mkdir -p "$dir/payload/tests"
for exe in "$@"; do
  name="${exe##*/}"
  test -x "$exe"
  grep -Fxq -- "${name%-*}" "$VM_PROBES/x86-targets.txt"
  cp -- "$exe" "$dir/payload/tests/${name%-*}"
done
install -m 0755 "$VM_PROBES/x86-guest.sh" "$dir/payload/run-tests"
cp "$VM_BOOT/base.cpio" "$dir/one.initrd"
(cd "$dir/payload"; find run-tests tests -print0 | cpio -o -0 --quiet -H newc --owner=0:0) >> "$dir/one.initrd"
timeout 2000 docker run --pull never --rm --network none --user "$(id -u):$(id -g)" \
  --cap-drop ALL --security-opt no-new-privileges --read-only \
  --volume "$dir/one.initrd:/run.initrd:ro" --volume "$VM_BOOT/kernel.img:/kernel.img:ro" \
  --entrypoint qemu-system-x86_64 "$VM_IMAGE" -machine pc,accel=tcg -cpu max \
  -smp 2 -m 2G -nodefaults -no-reboot -nographic -serial stdio -monitor none -nic none \
  -kernel /kernel.img -initrd /run.initrd \
  -append 'console=ttyS0 init=/init rdinit=/init loglevel=3 panic=1' 2>&1 | tee "$dir/output"
test "$(grep -c '^test result: ok\.' "$dir/output")" = "$#"
grep -q '^GUEST_DONE=0' "$dir/output"
grep -q '^VM_STATUS=0' "$dir/output"
for exe in "$@"; do
  name="${exe##*/}"
  grep -q "^BINARY=${name%-*}" "$dir/output"
  sha256sum -- "$exe"
done
