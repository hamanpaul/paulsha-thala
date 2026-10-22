#!/bin/sh
# Fixture daemon for the SIGTERM-during-reload tests. It is committed, never written by a test:
# exec of a file that a test thread just wrote can fail with ETXTBSY when another thread forks
# while the writer fd is open. State files live next to the symlink that the test execs.
dir=${0%/*}
trap '/bin/sleep 0.5; exit 0' TERM
printf ready > "$dir/daemon-ready"
while :; do /bin/sleep 0.01; done
