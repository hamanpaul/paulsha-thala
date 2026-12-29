#!/bin/bash
[[ $$ == 1 ]] || exit 2
exec </dev/console >/dev/console 2>&1
export PATH=/usr/local/bin:/usr/local/sbin:/usr/bin:/usr/sbin:/bin:/sbin
export LANG=C.UTF-8 HOME=/root
echo VM_START
hostname thala-test
echo '127.0.0.1 localhost thala-test' >/etc/hosts
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sysfs /sys
mountpoint -q /dev || mount -t devtmpfs devtmpfs /dev
mountpoint -q /run || mount -t tmpfs tmpfs /run
mkdir -p /dev/pts /dev/shm /run/lock /sys/fs/cgroup /test
mountpoint -q /dev/pts || mount -t devpts devpts /dev/pts -o gid=5,mode=0620
mountpoint -q /dev/shm || mount -t tmpfs tmpfs /dev/shm -o mode=1777
mountpoint -q /sys/fs/cgroup || mount -t cgroup2 none /sys/fs/cgroup
echo 1 >/proc/sys/kernel/sysrq
rc=1
mount -o ro /dev/vdb /test && bash /test/run && rc=0
echo VM_DONE=$rc
sync
echo o >/proc/sysrq-trigger
exec sleep 45
