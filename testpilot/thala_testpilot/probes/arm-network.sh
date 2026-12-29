#!/bin/bash
set -eu -o pipefail
umask 022
grep -q 'init=/usr/local/sbin/thala-vm' /proc/cmdline
mode=$(cat /test/family)
date -s "@$(cat /test/epoch)"
echo "VM_GUEST $(uname -mr)"
for module in virtio_net overlay nf_conntrack_netlink br_netfilter bridge ip_tables iptable_nat iptable_filter veth;do modprobe "$module" || echo "modprobe $module";done
ip link set lo up
ip link set eth0 up
ip addr add 192.0.2.15/24 dev eth0
ip route add default via 192.0.2.1
ip -br addr
iptables -P FORWARD DROP
echo '1' > /proc/sys/net/ipv4/ip_forward
echo "0" > /proc/sys/net/ipv6/conf/all/disable_ipv6
echo "0" > /proc/sys/net/ipv6/conf/default/disable_ipv6
if [[ "$mode" == 4 ]]; then
  install -m 0755 /test/bin/docker /usr/local/bin/docker
  export PATH=/usr/local/bin:$PATH
  docker --version
  flags=()
  expected=5
else
  test "$mode" = 6
  flags=(--ipv6 --fixed-cidr-v6=fdab:1234:56aa::/64)
  expected=1
fi
export DOCKER_API_VERSION=1.47
export DOCKER_HOST=unix:///var/run/docker.sock
dockerd "${flags[@]}" -H "$DOCKER_HOST" --log-level=warn --exec-opt native.cgroupdriver=cgroupfs --storage-driver=overlay2 > /tmp/daemon.log 2>&1 &
daemon=$!
trap 'kill -TERM "$daemon" 2>/dev/null || true;wait "$daemon" || true' EXIT
for n in {1..100};do
  if docker info >/tmp/info 2>&1;then break;fi
  if ! kill -0 "$daemon";then break;fi
  sleep 0.2
done
docker info --format 'GUEST_DOCKER {{.ServerVersion}} {{.Driver}} {{.Architecture}} {{.CgroupVersion}}' || { tail -23 /tmp/daemon.log;exit 1; }
ip addr show docker0
docker network inspect bridge --format '{{.Driver}} {{range .IPAM.Config}}{{.Gateway}}{{end}}'
test -s /test/ci-test.tar
docker load -i /test/ci-test.tar > /tmp/load.log 2>&1 || { tail -6 /tmp/load.log;exit 1; }
tail -1 /tmp/load.log
export THALA_EGRESS_TEST_IMAGE="$(cat /test/image-name)" THALA_EGRESS_ROOT_ACCEPTANCE=1 THALA_JUDGMENT_ROOT_ACCEPTANCE=1
export RUST_TEST_THREADS=1 PROPTEST_CASES=512
target="$(cat /test/source-path)"
mkdir -p "$(dirname "$target")"
ln -s /test/code "$target"
cd "$target/crates/thala-daemon"
docker run -d --name smoke --entrypoint /bin/sleep "$THALA_EGRESS_TEST_IMAGE" 60 >/dev/null
for api in 1.41 1.44 1.47 1.49 1.52;do DOCKER_API_VERSION="$api" docker inspect --format "IP $api {{range .NetworkSettings.Networks}}({{.GlobalIPv6Address}}) ip={{.IPAddress}}{{end}}" smoke || true;done
docker rm -f smoke >/dev/null
count=0;rc=0
while read -r suite name;do
  if [[ "$name" = *ipv6* ]]; then
    [[ "$mode" = 6 ]] || continue
  else
    [[ "$mode" = 4 ]] || continue
  fi
  echo VM_RUN "$suite" "$name"
  dir=$(mktemp -d)
  if HOME="$dir" THALA_HOST_ROOT="$dir" timeout 420 "/test/bin/$suite" --ignored --exact "$name" --test-threads=1 --nocapture </dev/null > /tmp/test.log 2>&1 && grep -Fq 'test result: ok. 1 passed; 0 failed' /tmp/test.log;then
     echo VM_PASS "$name"
     count=$((count+1))
  else
     echo VM_FAIL "$name"
     head -25 /tmp/test.log|cut -c1-470
     tail -8 /tmp/daemon.log|cut -c1-180
     rc=1
  fi
done < /test/bin/fixtures
echo VM_TOTAL "$count"
test "$count" = "$expected" && exit "$rc"
exit 1
