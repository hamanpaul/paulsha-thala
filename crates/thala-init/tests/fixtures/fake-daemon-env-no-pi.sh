#!/bin/sh
# Environment probe, empty THALA_PI_BIN must not be forwarded. Committed to avoid ETXTBSY.
set -eu
test "$THALA_CODEX_BIN" = /wp8/codex
test "$THALA_CLAUDE_BIN" = /wp8/claude
test "$THALA_AGY_BIN" = /wp8/agy
test "${THALA_PI_BIN+x}" != x
test "${THALA_FAKE_SCENARIO+x}" != x
test "${HOME+x}" != x
