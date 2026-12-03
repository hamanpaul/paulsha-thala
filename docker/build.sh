#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"
target=""
tag=""
requested_source_tree="${THALA_BUILD_SOURCE_TREE:-}"
source_tree=unknown
test_support=0

usage() {
  cat <<'USAGE'
usage: docker/build.sh --target prod|ci-release|ci-test --tag IMAGE [--test-support]

Builds one M4 image flavor with the versions locked in docker/versions.env.
All flavors vendor the build source Cargo.lock for every target into /opt/thala/cargo-vendor.
The image records cargo-vendor-lock.sha256, cargo-vendor-files.sha256 and cargo-vendor.digest
under /opt/thala; rebuilding a T1 RC updates this offline dependency set together with code.
Optional prod vendor input (O-02 agy), read from the environment:
  THALA_AGY_FILE + THALA_AGY_SHA256   local executable (e.g. the owner's installed agy)
  THALA_AGY_URL  + THALA_AGY_SHA256   download
The sha256 is always verified; with neither source the image omits agy and records it in
the thala.harness-absent label. pi is installed from docker/harness/package-lock.json.
USAGE
}

while (($#)); do
  case "$1" in
    --target) target="${2:?missing --target value}"; shift 2 ;;
    --tag) tag="${2:?missing --tag value}"; shift 2 ;;
    --test-support) test_support=1; shift ;;
    --help|-h) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

case "$target" in prod|ci-release|ci-test) ;; *) echo "invalid --target: $target" >&2; usage >&2; exit 2 ;; esac
if [[ -z "$tag" ]]; then echo "--tag is required" >&2; usage >&2; exit 2; fi
if [[ "$target" == ci-test ]]; then test_support=1; fi
if [[ "$target" == prod && "$test_support" == 1 ]]; then
  echo "prod cannot enable test-support" >&2
  exit 2
fi

if [[ -n "${THALA_PI_URL:-}${THALA_PI_SHA256:-}" ]]; then
  echo "THALA_PI_URL/THALA_PI_SHA256 are retired: pi is installed from docker/harness/package-lock.json" >&2
  exit 2
fi
vendor_context=""
cleanup_vendor_context() {
  if [[ -n "$vendor_context" ]]; then rm -rf -- "$vendor_context"; fi
}
trap cleanup_vendor_context EXIT
absent_list=()
if [[ -n "${THALA_AGY_FILE:-}" ]]; then
  if [[ "$target" != prod ]]; then
    echo "THALA_AGY_FILE is a prod-only input; CI images use the fake agy" >&2
    exit 2
  fi
  if [[ -n "${THALA_AGY_URL:-}" ]]; then
    echo "THALA_AGY_FILE and THALA_AGY_URL are mutually exclusive" >&2
    exit 2
  fi
  if [[ ! "${THALA_AGY_SHA256:-}" =~ ^[0-9a-f]{64}$ ]]; then
    echo "THALA_AGY_FILE requires THALA_AGY_SHA256 (64 lowercase hex digits)" >&2
    exit 2
  fi
  agy_file="$(readlink -f -- "$THALA_AGY_FILE" || true)"
  if [[ -z "$agy_file" || ! -f "$agy_file" ]]; then
    echo "THALA_AGY_FILE is not a regular file: $THALA_AGY_FILE" >&2
    exit 2
  fi
  vendor_context="$(mktemp -d "${TMPDIR:-/tmp}/thala-vendor.XXXXXX")"
  cp -- "$agy_file" "$vendor_context/agy"
  # Verify the copy that enters the build context, not the source path that could change.
  agy_actual="$(sha256sum -- "$vendor_context/agy")"
  if [[ "${agy_actual%% *}" != "$THALA_AGY_SHA256" ]]; then
    echo "THALA_AGY_FILE sha256 does not match THALA_AGY_SHA256; refusing to build" >&2
    exit 2
  fi
elif [[ "$target" == prod ]]; then
  case "${THALA_AGY_URL:+url}:${THALA_AGY_SHA256:+sha}" in
    url:sha) ;;
    :) absent_list+=(agy) ;;
    *) echo "prod requires both THALA_AGY_URL and THALA_AGY_SHA256, or neither" >&2; exit 1 ;;
  esac
fi
harness_absent=$(IFS=,; echo "${absent_list[*]}")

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
  --build-arg "CODEX_VERSION=$CODEX_VERSION"
  --build-arg "CLAUDE_VERSION=$CLAUDE_VERSION"
  --build-arg "AGY_VERSION=$AGY_VERSION"
  --build-arg "PI_VERSION=$PI_VERSION"
  --build-arg "COPILOT_VERSION=$COPILOT_VERSION"
  --build-arg "GH_VERSION=$GH_VERSION"
  --build-arg "GH_LINUX_AMD64_SHA256=$GH_LINUX_AMD64_SHA256"
  --build-arg "GIT_MIN_VERSION=$GIT_MIN_VERSION"
  --build-arg "THALA_BUILD_SOURCE_TREE=$source_tree"
  --build-arg "THALA_FAKE_HARNESSES=$([[ "$target" == prod ]] && printf 0 || printf 1)"
  --build-arg "THALA_TEST_SUPPORT=$test_support"
  --build-arg "THALA_HARNESS_ABSENT=$harness_absent"
  --label "thala.harness-absent=$harness_absent"
)
for variable in THALA_AGY_URL THALA_AGY_SHA256; do
  if [[ -n "${!variable:-}" ]]; then build_args+=(--build-arg "$variable=${!variable}"); fi
done
if [[ -n "$vendor_context" ]]; then
  build_args+=(--build-context "thala-vendor=$vendor_context")
fi

docker build --platform linux/amd64 --file "$script_dir/Dockerfile" --target "$target" --tag "$tag" \
  "${build_args[@]}" "$repo_root"
