#!/usr/bin/env bash
# F-MQ7: execute the candidate's complete E0 fixture in a disposable Linux container.
# Requires Docker on the orchestrator/CI host. No credentials, host state, or network at runtime.
# Uses the existing test-builder target; does not alter the runtime image or CI workflow.
set -euo pipefail
wp9_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
wp9_image=${THALA_WP9_IMAGE:-thala-wp9-e0:local}
wp9_context=$(mktemp -d)
trap 'rm -rf "$wp9_context"' EXIT
docker build --target test-builder -t "${wp9_image}-builder" "$wp9_root"
cat > "$wp9_context/Dockerfile" <<'DOCKERFILE'
ARG WP9_BASE
FROM ${WP9_BASE}
RUN cargo test --locked -p thala-daemon --features test-support --test m4_merge --no-run
USER 23003:23003
ENTRYPOINT ["/bin/sh", "-c", "for test in /workspace/target/test-support/debug/deps/m4_merge-*; do if [ -f \"$test\" ] && [ -x \"$test\" ]; then exec \"$test\" e0_development_claim_reaches_done_via_local_merge --nocapture --test-threads=1; fi; done; exit 1"]
DOCKERFILE
docker build --build-arg "WP9_BASE=${wp9_image}-builder" -t "$wp9_image" "$wp9_context"
docker run --rm --network none --read-only --tmpfs /tmp:rw,exec,mode=1777 "$wp9_image"
