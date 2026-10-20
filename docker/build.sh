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
Optional prod vendor inputs are read from THALA_AGY_URL, THALA_AGY_SHA256,
THALA_PI_URL, and THALA_PI_SHA256.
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

absent_list=()
if [[ "$target" == prod ]]; then
  case "${THALA_AGY_URL:+url}:${THALA_AGY_SHA256:+sha}" in
    url:sha) ;;
    :) absent_list+=(agy) ;;
    *) echo "prod requires both THALA_AGY_URL and THALA_AGY_SHA256, or neither" >&2; exit 1 ;;
  esac
  case "${THALA_PI_URL:+url}:${THALA_PI_SHA256:+sha}" in
    url:sha) ;;
    :) absent_list+=(pi) ;;
    *) echo "prod requires both THALA_PI_URL and THALA_PI_SHA256, or neither" >&2; exit 1 ;;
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
  --build-arg "GH_VERSION=$GH_VERSION"
  --build-arg "GH_LINUX_AMD64_SHA256=$GH_LINUX_AMD64_SHA256"
  --build-arg "GIT_MIN_VERSION=$GIT_MIN_VERSION"
  --build-arg "THALA_BUILD_SOURCE_TREE=$source_tree"
  --build-arg "THALA_FAKE_HARNESSES=$([[ "$target" == prod ]] && printf 0 || printf 1)"
  --build-arg "THALA_TEST_SUPPORT=$test_support"
  --build-arg "THALA_HARNESS_ABSENT=$harness_absent"
  --label "thala.harness-absent=$harness_absent"
)
for variable in THALA_AGY_URL THALA_AGY_SHA256 THALA_PI_URL THALA_PI_SHA256; do
  if [[ -n "${!variable:-}" ]]; then build_args+=(--build-arg "$variable=${!variable}"); fi
done

docker build --platform linux/amd64 --file "$script_dir/Dockerfile" --target "$target" --tag "$tag" \
  "${build_args[@]}" "$repo_root"
