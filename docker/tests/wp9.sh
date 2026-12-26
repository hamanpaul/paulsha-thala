#!/usr/bin/env bash
# F-MQ7 container acceptance. Candidate image is built separately with docker/build.sh
# ci-release. The old Linux test-builder integration remains in wp9-linux.sh.
# Enable after WP4a-2 (Core --init/layout), WP5 (discovery), and WP8 (UID/job
# isolation/object import) land. Missing dependencies FAIL; they never count as PASS.
set -euo pipefail
if (($# != 1)); then
  echo 'usage: docker/tests/wp9.sh CI_RELEASE_IMAGE' >&2
  exit 2
fi
wp9_image="$1"
wp9_tests=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
wp9_tmp=$(mktemp -d)
wp9_suffix=${wp9_tmp##*.}
wp9_container="thala-wp9-e0-${wp9_suffix}"
wp9_volumes=()
wp9_mounts=()
wp9_runtime_mounts=()
cleanup() {
  wp9_rc=$?
  if ((wp9_rc != 0)); then
    docker logs "$wp9_container" >&2 2>/dev/null || true
    docker exec --user 23003:23003 "$wp9_container" thala doctor >&2 2>/dev/null || true
  fi
  docker rm -f "$wp9_container" >/dev/null 2>&1 || true
  if ((${#wp9_volumes[@]})); then docker volume rm "${wp9_volumes[@]}" >/dev/null; fi
  rm -rf "$wp9_tmp"
  exit "$wp9_rc"
}
trap cleanup EXIT
wp9_flavor=$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$wp9_image")
[[ "$wp9_flavor" == ci-release ]] || { echo "F-MQ7 requires ci-release, got $wp9_flavor" >&2; exit 1; }
wp9_id=$(docker image inspect --format '{{.Id}}' "$wp9_image")
printf 'F-MQ7 image_id=%s flavor=%s image=%s\n' "$wp9_id" "$wp9_flavor" "$wp9_image"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  printf -- '- F-MQ7 candidate: `%s` flavor=`%s`\n' "$wp9_id" "$wp9_flavor" >> "$GITHUB_STEP_SUMMARY"
fi
# Pin all runs to the inspected content, even if a tag changes during the fixture.
wp9_image=$wp9_id
for wp9_kind in state git claim releases credentials; do
  wp9_volume="thala-wp9-${wp9_kind}-${wp9_suffix}"
  docker volume create "$wp9_volume" >/dev/null
  wp9_volumes+=("$wp9_volume")
  wp9_destination="/$wp9_kind"
  wp9_readonly=""
  if [[ "$wp9_kind" == credentials ]]; then
    wp9_destination=/run/thala-cred-src
    wp9_readonly=,readonly
  fi
  wp9_mounts+=(--mount "type=volume,src=$wp9_volume,dst=$wp9_destination")
  wp9_runtime_mounts+=(--mount "type=volume,src=$wp9_volume,dst=$wp9_destination$wp9_readonly")
done
mkdir -p "$wp9_tmp/config"
# Preparation uses only shipped release binaries; no cargo, test-support binary,
# result seeding, UID relaxation, or writable image layer is involved.
docker run --rm --network none --read-only --tmpfs /tmp:rw,mode=1777 \
  "${wp9_mounts[@]}" --mount "type=bind,src=$wp9_tmp/config,dst=/etc/thala" \
  --mount "type=bind,src=$wp9_tests,dst=/wp9,readonly" \
  --entrypoint python3 "$wp9_image" /wp9/wp9-ci-release.py prepare
# Keep the production tini -> thala-init -> daemon -> Core startup chain.
docker run -d --name "$wp9_container" --network none --read-only \
  --security-opt=no-new-privileges --cap-drop=ALL \
  --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
  --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
  "${wp9_runtime_mounts[@]}" --mount "type=bind,src=$wp9_tmp/config,dst=/etc/thala,readonly" \
  --mount "type=bind,src=$wp9_tests,dst=/wp9,readonly" \
  --env THALA_CODEX_BIN=/claim/e0/harness/codex \
  --env THALA_CLAUDE_BIN=/claim/e0/harness/claude \
  --env THALA_AGY_BIN=/claim/e0/harness/agy \
  --env THALA_CONFIG=/etc/thala/daemon.json "$wp9_image" >/dev/null
docker exec "$wp9_container" python3 /wp9/wp9-ci-release.py drive
printf 'PASS F-MQ7 e0_development_claim_reaches_done_via_local_merge image_id=%s flavor=%s\n' "$wp9_id" "$wp9_flavor"
