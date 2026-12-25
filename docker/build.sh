#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"
target=""
tag=""
replacement_out=""
requested_source_tree="${THALA_BUILD_SOURCE_TREE:-}"
source_tree=unknown
test_support=0

usage() {
  cat <<'USAGE'
usage: docker/build.sh --target prod|ci-release|ci-test --tag IMAGE [--test-support] [--replacement-installer-out DIR]

Builds production with current agent CLIs; CI and non-agent inputs remain locked.
All flavors vendor the build source Cargo.lock for every target into /opt/thala/cargo-vendor.
The image records cargo-vendor-lock.sha256, cargo-vendor-files.sha256 and cargo-vendor.digest
under /opt/thala; rebuilding a T1 RC updates this offline dependency set together with code.
Production requires THALA_AGY_FILE, the host's current agy executable.
CI uses fixed fake versions; production records installed versions and agy SHA256.
USAGE
}

while (($#)); do
  case "$1" in
    --target) target="${2:?missing --target value}"; shift 2 ;;
    --tag) tag="${2:?missing --tag value}"; shift 2 ;;
    --replacement-installer-out) replacement_out="${2:?missing --replacement-installer-out value}"; shift 2 ;;
    --test-support) test_support=1; shift ;;
    --help|-h) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

case "$target" in prod|ci-release|ci-test) ;; *) echo "invalid --target: $target" >&2; usage >&2; exit 2 ;; esac
if [[ -z "$tag" ]]; then echo "--tag is required" >&2; usage >&2; exit 2; fi
if [[ -n "$replacement_out" ]]; then
  if [[ "$target" != prod ]]; then echo "--replacement-installer-out requires prod" >&2; exit 2; fi
  if [[ -e "$replacement_out" || -L "$replacement_out" ]]; then echo "replacement installer destination already exists" >&2; exit 2; fi
fi
if [[ "$target" == ci-test ]]; then test_support=1; fi
if [[ "$target" == prod && "$test_support" == 1 ]]; then
  echo "prod cannot enable test-support" >&2
  exit 2
fi

if [[ -n "${THALA_PI_URL:-}${THALA_PI_SHA256:-}" ]]; then
  echo "THALA_PI_URL/THALA_PI_SHA256 are retired: production installs the current pi from npm at build time" >&2
  exit 2
fi
vendor_context=""
build_info_dir=""
replacement_tmp=""
cleanup_vendor_context() {
  if [[ -n "$vendor_context" ]]; then rm -rf -- "$vendor_context"; fi
  if [[ -n "$build_info_dir" ]]; then rm -rf -- "$build_info_dir"; fi
  if [[ -n "$replacement_tmp" ]]; then rm -rf -- "$replacement_tmp"; fi
}
trap cleanup_vendor_context EXIT
harness_absent=""
if [[ "$target" == prod ]]; then
  if [[ -z "${THALA_AGY_FILE:-}" || ! -f "$THALA_AGY_FILE" ]]; then
    echo "THALA_AGY_FILE is required and must be a regular file" >&2
    exit 2
  fi
  vendor_context="$(mktemp -d "${TMPDIR:-/tmp}/thala-vendor.XXXXXX")"
  cp -- "$THALA_AGY_FILE" "$vendor_context/agy"
elif [[ -n "${THALA_AGY_FILE:-}" ]]; then
  echo "THALA_AGY_FILE is a prod-only input" >&2
  exit 2
fi

# This file is repository-controlled shell assignments only.
# shellcheck disable=SC1091
source "$script_dir/versions.env"
if [[ ! "$UBUNTU_SNAPSHOT" =~ ^[0-9]{8}T[0-9]{6}Z$ || ! "$UBUNTU_BASE_CREATED" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then
  echo "invalid Ubuntu base creation date or snapshot timestamp" >&2
  exit 2
fi
snapshot_day="${UBUNTU_SNAPSHOT%%T*}"
base_day="${UBUNTU_BASE_CREATED//-/}"
if [[ "$snapshot_day" < "$base_day" ]]; then
  echo "Ubuntu snapshot $snapshot_day predates digest-locked base image $UBUNTU_BASE_CREATED" >&2
  exit 2
fi
if git -C "$repo_root" rev-parse --verify HEAD >/dev/null 2>&1; then
  if source_status="$(git -C "$repo_root" status --porcelain --untracked-files=normal)" && [[ -z "$source_status" ]]; then
    source_tree="$(git -C "$repo_root" rev-parse 'HEAD^{tree}')"
  fi
fi
if [[ -n "$requested_source_tree" && "$source_tree" != unknown && "$requested_source_tree" != "$source_tree" ]]; then
  echo "THALA_BUILD_SOURCE_TREE does not match the clean source tree; refusing a mislabeled image" >&2
  exit 3
fi
if [[ "$target" == prod && "$source_tree" == unknown ]]; then
  echo "prod image requires a clean source tree id; refusing to label an uncommitted build" >&2
  exit 3
fi

case "$(uname -m)" in
  x86_64) platform=linux/amd64 ;;
  aarch64) platform=linux/arm64 ;;
  *) echo "unsupported host architecture: $(uname -m)" >&2; exit 2 ;;
esac

build_args=(
  --build-arg "UBUNTU_VERSION=$UBUNTU_VERSION"
  --build-arg "UBUNTU_DIGEST=$UBUNTU_DIGEST"
  --build-arg "UBUNTU_BASE_CREATED=$UBUNTU_BASE_CREATED"
  --build-arg "UBUNTU_SNAPSHOT=$UBUNTU_SNAPSHOT"
  --build-arg "CA_CERTIFICATES_VERSION=$CA_CERTIFICATES_VERSION"
  --build-arg "RUST_VERSION=$RUST_VERSION"
  --build-arg "RUST_DIGEST=$RUST_DIGEST"
  --build-arg "NODE_VERSION=$NODE_VERSION"
  --build-arg "NODE_LINUX_X64_SHA256=$NODE_LINUX_X64_SHA256"
  --build-arg "NODE_LINUX_ARM64_SHA256=$NODE_LINUX_ARM64_SHA256"
  --build-arg "CODEX_VERSION=$CODEX_VERSION"
  --build-arg "CLAUDE_VERSION=$CLAUDE_VERSION"
  --build-arg "AGY_VERSION=$AGY_VERSION"
  --build-arg "PI_VERSION=$PI_VERSION"
  --build-arg "COPILOT_VERSION=$COPILOT_VERSION"
  --build-arg "GH_VERSION=$GH_VERSION"
  --build-arg "GH_LINUX_AMD64_SHA256=$GH_LINUX_AMD64_SHA256"
  --build-arg "GH_LINUX_ARM64_SHA256=$GH_LINUX_ARM64_SHA256"
  --build-arg "GIT_MIN_VERSION=$GIT_MIN_VERSION"
  --build-arg "THALA_BUILD_SOURCE_TREE=$source_tree"
  --build-arg "THALA_FAKE_HARNESSES=$([[ "$target" == prod ]] && printf 0 || printf 1)"
  --build-arg "THALA_TEST_SUPPORT=$test_support"
  --build-arg "THALA_HARNESS_ABSENT=$harness_absent"
  --label "thala.harness-absent=$harness_absent"
)
if [[ -n "$vendor_context" ]]; then
  build_args+=(--build-context "thala-vendor=$vendor_context")
fi

if [[ "$target" == prod ]]; then
  build_args+=(--no-cache-filter real-harness)
fi

build_info_target=release-build-info
if [[ "$target" == ci-test ]]; then build_info_target=test-build-info; fi
build_info_dir="$(mktemp -d "${TMPDIR:-/tmp}/thala-build-info.XXXXXX")"
docker build --platform "$platform" --file "$script_dir/Dockerfile" --target "$build_info_target" \
  --output "type=local,dest=$build_info_dir" "${build_args[@]}" "$repo_root"
labels="$(python3 -I "$repo_root/scripts/container/thala-ctl.d/image-contract.py" labels "$(cat "$build_info_dir/build-info.json")")"
while IFS= read -r label; do
  build_args+=(--label "$label")
done <<< "$labels"

if ! docker build --platform "$platform" --file "$script_dir/Dockerfile" --target "$target" --iidfile "$build_info_dir/image-id" \
  "${build_args[@]}" "$repo_root"; then
  echo "image build failed" >&2; exit 3
fi
if ! image_id="$(cat "$build_info_dir/image-id")" || [[ -z "$image_id" ]]; then
  echo "cannot read image id" >&2; exit 3
fi
if ! image_labels="$(docker image inspect --format '{{json .Config.Labels}}' "$image_id")"; then
  echo "cannot inspect image labels" >&2; exit 3
fi
if ! image_info="$(docker run --rm --network none --read-only --entrypoint /opt/thala/bin/thala-daemon "$image_id" --build-info)"; then
  echo "cannot read image build-info" >&2; exit 3
fi
if ! manifest="$(docker run --rm --network none --read-only --entrypoint /bin/cat "$image_id" /opt/thala/builtin-release/manifest.json)"; then
  echo "cannot read image builtin manifest" >&2; exit 3
fi
if ! python3 -I "$repo_root/scripts/container/thala-ctl.d/image-contract.py" verify "$image_labels" "$image_info" "$manifest"; then
  echo "image contract verification failed" >&2; exit 3
fi
if ! docker tag "$image_id" "$tag"; then
  echo "image tag failed" >&2; exit 3
fi

if [[ -n "$replacement_out" ]]; then
  if ! replacement_tmp="$(mktemp -d "$(dirname -- "$replacement_out")/.$(basename -- "$replacement_out").XXXXXX")"; then
    echo "cannot create replacement installer temporary directory" >&2; exit 3
  fi
  if ! docker build --platform "$platform" --file "$script_dir/Dockerfile" --target replacement-installer \
    --output "type=local,dest=$replacement_tmp" "${build_args[@]}" "$repo_root"; then
    echo "replacement installer export failed" >&2; exit 3
  fi
  if ! replacement_sha="$(python3 -I - "$replacement_tmp" "$source_tree" <<'PY'
import hashlib, json, pathlib, re, sys
try:
    root = pathlib.Path(sys.argv[1])
    manifest = json.loads((root / 'manifest.json').read_text())
    digest = manifest['binary_sha256']
    info = manifest['build_info']
    assert type(manifest['format_version']) is int and manifest['format_version'] == 1
    assert manifest['binary'] == 'thala-installer'
    assert isinstance(digest, str) and re.fullmatch(r'[0-9a-f]{64}', digest)
    assert hashlib.sha256((root / 'thala-installer').read_bytes()).hexdigest() == digest
    assert info['build_flavor'] == 'replacement_install' and info['source_tree'] == sys.argv[2]
    print(digest)
except (OSError, ValueError, KeyError, TypeError, AssertionError):
    sys.exit(1)
PY
)"; then
    echo "replacement installer verification failed" >&2; exit 3
  fi
  if ! chmod 0700 "$replacement_tmp" || ! mv -T -n -- "$replacement_tmp" "$replacement_out" || [[ -e "$replacement_tmp" ]]; then
    echo "replacement installer delivery failed" >&2; exit 3
  fi
  replacement_tmp=""
  printf 'replacement-installer sha256=%s source_tree=%s dir=%s\n' "$replacement_sha" "$source_tree" "$replacement_out"
fi
