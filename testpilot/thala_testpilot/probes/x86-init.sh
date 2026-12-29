#!/usr/bin/busybox sh
[ "$$" = 1 ] || exit 2
export PATH=/usr/bin:/bin
/usr/bin/busybox mount -t devtmpfs devtmpfs /dev
exec </dev/console >/dev/console 2>&1
echo INIT_BEGIN
/usr/bin/busybox mount -t proc proc /proc
/usr/bin/busybox --install -s /bin
mount -t sysfs sysfs /sys
mkdir -p /dev/pts /dev/shm /root
mount -t devpts devpts /dev/pts
chmod 1777 /tmp
chown 1000:1000 /home/check /work
su check -s /bin/sh -c /run-tests
echo VM_STATUS=$?
/usr/bin/busybox poweroff -f
