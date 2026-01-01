#!/bin/sh
# A2-2 探針：把收到的 THALA_CONFIG 與 THALA_RUN_DIR 記到 run 目錄後等待 TERM。
dir=${0%/*}
printf '%s' "$THALA_CONFIG" > "$dir/seen-config"
printf '%s' "${THALA_RUN_DIR-unset}" > "$dir/seen-run-dir"
printf ready > "$dir/daemon-ready"
trap 'exit 0' TERM
while :; do /bin/sleep 0.01; done
