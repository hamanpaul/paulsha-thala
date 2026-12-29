ARG UBUNTU_VERSION
ARG UBUNTU_DIGEST
ARG TRUST_IMAGE
FROM ${TRUST_IMAGE} AS trust
FROM ubuntu:${UBUNTU_VERSION}@${UBUNTU_DIGEST} AS runtime-base
ARG UBUNTU_SNAPSHOT
ENV DEBIAN_FRONTEND=noninteractive
COPY --from=trust /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
RUN set -eux; \
    sed -i "s|http://archive.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|https://archive.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|http://security.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|https://security.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|http://ports.ubuntu.com/ubuntu-ports/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|https://ports.ubuntu.com/ubuntu-ports/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g" /etc/apt/sources.list.d/ubuntu.sources; \
    printf 'Acquire::Check-Valid-Until "false";\nAcquire::Retries "4";\n' >/etc/apt/apt.conf.d/99snapshot; \
    apt-get update
FROM runtime-base AS tools
RUN apt-get install -y --no-install-recommends qemu-system-arm qemu-utils e2fsprogs cpio gzip xz-utils zstd
FROM runtime-base AS guest
RUN apt-get install -y --no-install-recommends \
    linux-image-virtual linux-base initramfs-tools busybox-static zstd kmod coreutils python3 docker.io \
    git iproute2 iptables sudo tshark tcpdump conntrack jq ethtool curl ca-certificates procps \
    util-linux xz-utils perl psmisc socat openssl net-tools && \
    for n in virtio_blk virtio_net ext4 overlay nf_conntrack_netlink bridge br_netfilter ip_tables iptable_nat iptable_filter veth;do \
        modinfo -k "$(ls /lib/modules | head -1)" "$n" 2>/dev/null |head -1;done && \
    ls -l /boot
RUN mkdir -p /etc/initramfs-tools /test /run /sys /tmp /sysroot; \
    for n in virtio virtio_mmio virtio_net virtio_blk virtio_pci ext4;do echo "$n" >>/etc/initramfs-tools/modules;done; \
    update-initramfs -u -k all; \
    test -n "$(ls /boot/initrd.img-*)"
FROM tools AS disk
COPY --from=guest / /guest
FROM tools AS runner
