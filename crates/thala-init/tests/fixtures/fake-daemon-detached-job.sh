#!/bin/sh
# Fixture daemon that leaves a setsid job behind. Committed (not written at test time) to avoid
# ETXTBSY; state files sit beside the exec'd symlink.
dir=${0%/*}
trap 'rm -f "$dir/daemon-ready"; exit 0' TERM
setsid /bin/sleep 60 &
echo $! > "$dir/setsid-job.pid"
printf ready > "$dir/daemon-ready"
while :; do /bin/sleep 0.01; done
