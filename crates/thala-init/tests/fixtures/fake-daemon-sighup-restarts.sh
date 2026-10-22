#!/bin/sh
# Fixture daemon that always fails fast, to drive the supervisor into restarts_exhausted.
# Committed (not written at test time) to avoid ETXTBSY; state files sit beside the exec'd symlink.
dir=${0%/*}
starts_file=$dir/daemon-starts
job_pid_file=$dir/setsid-job.pid
trap 'exit 0' TERM
printf x >> "$starts_file"
if [ ! -f "$job_pid_file" ]; then setsid /bin/sleep 60 & echo $! > "$job_pid_file"; fi
count=$(wc -c < "$starts_file")
[ "$count" -lt 11 ] || exec /bin/sleep 2
exit 1
