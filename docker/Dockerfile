# Multi-stage M4 image. Build values are passed from docker/versions.env by
# docker/build.sh; default values also keep direct `docker build` reproducible.
ARG UBUNTU_VERSION=24.04
ARG UBUNTU_DIGEST=sha256:534baea6a22c03a63003dbc8dbe78fe34bc0d7e595d9a9dc9834884ff530eb55
ARG UBUNTU_BASE_CREATED=2026-09-18
ARG UBUNTU_SNAPSHOT=20260920T000000Z
ARG CA_CERTIFICATES_VERSION=20260601~24.04.1
ARG RUST_VERSION=1.96.1
ARG RUST_DIGEST=sha256:a339861ae23e9abb272cea45dfafde21760d2ce6577a70f8a926153677902663
ARG NODE_VERSION=22.20.0
ARG NODE_LINUX_X64_SHA256=00bbd05e306ea68b6e13e17360d0e2f680b493ef95f2fea1c4296ff7437530bc
ARG NODE_LINUX_ARM64_SHA256=06907b9c088ce62305bc1530e5c1ae1510245114645768f7750c349c5b6fe667
ARG CODEX_VERSION=0.162.1
ARG CLAUDE_VERSION=2.1.300
ARG AGY_VERSION=1.4.3
ARG PI_VERSION=1.3.0
ARG COPILOT_VERSION=1.0.92
ARG GH_VERSION=2.101.0
ARG GH_LINUX_AMD64_SHA256=9bca2d1c16825f109907a23307628a2f0698fbf99662b73a5cf0b020293072b8
ARG GH_LINUX_ARM64_SHA256=b57e8063f18862647c9d22727c32e9da1b963f8bf9db648fe123a6975695640f
ARG GIT_MIN_VERSION=2.38
ARG THALA_BUILD_SOURCE_TREE=unknown
ARG THALA_FAKE_HARNESSES=0
ARG THALA_TEST_SUPPORT=0

# Local vendor files (O-02 agy from the owner's host). Empty by default; docker/build.sh
# replaces this stage with `--build-context thala-vendor=<dir>` when THALA_AGY_FILE is set.
FROM scratch AS thala-vendor

# R34: Cargo.lock is the authority for every target (cargo vendor has no target filter).
# No host registry/cache is accepted as a substitute for this complete source set.
FROM rust:${RUST_VERSION}-bookworm@${RUST_DIGEST} AS cargo-vendor
WORKDIR /workspace
COPY . .
RUN set -eux; \
    mkdir -p /opt/thala; \
    cargo vendor --locked --versioned-dirs /opt/thala/cargo-vendor > /opt/thala/cargo-vendor-config.toml; \
    sha256sum Cargo.lock > /opt/thala/cargo-vendor-lock.sha256; \
    cd /opt/thala; \
    find cargo-vendor -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > cargo-vendor-files.sha256; \
    sha256sum cargo-vendor-files.sha256 > cargo-vendor.digest; \
    chown -R 0:0 /opt/thala; \
    find /opt/thala -type d -exec chmod 0755 {} +; \
    find /opt/thala -type f -exec chmod 0644 {} +; \
    chmod -R a-w /opt/thala

FROM rust:${RUST_VERSION}-bookworm@${RUST_DIGEST} AS builder
ARG THALA_BUILD_SOURCE_TREE
WORKDIR /workspace
COPY . .
RUN THALA_BUILD_SOURCE_TREE="$THALA_BUILD_SOURCE_TREE" cargo build --release --locked \
      -p thala-init --bin thala-init \
      -p thala-daemon --bin thala-daemon --bin thala-core --bin thala --bin thala-installer --bin thala-isolation-probe --bin thala-judgment-proxy
# .cargo/config.toml 的 SQLite 編譯選項必須進入正式執行檔。
RUN grep -aq 'DEFAULT_MEMSTATUS=0' target/release/thala-core

# This stage is deliberately separate: its test-support binaries never enter
# prod or ci-release. ci-release only copies the fake harness executable.
FROM rust:${RUST_VERSION}-bookworm@${RUST_DIGEST} AS test-builder
ARG THALA_BUILD_SOURCE_TREE
WORKDIR /workspace
COPY . .
ENV CARGO_TARGET_DIR=/workspace/target/test-support
RUN THALA_BUILD_SOURCE_TREE="$THALA_BUILD_SOURCE_TREE" cargo build --release --locked \
      -p thala-daemon --features test-support \
      --bin thala-daemon --bin thala-core --bin thala --bin thala-installer --bin thala-isolation-probe --bin thala-judgment-proxy --bin thala-fake-harness
# M5 fake-mode freeze generator (WP17); copied into ci-test only.
RUN cargo build --release --locked -p thala-testkit --bin thala-m5-fake-freeze --bin thala-m5-t0-fixture

FROM builder AS release-info-source
RUN /workspace/target/release/thala-daemon --build-info > /build-info.json
FROM scratch AS release-build-info
COPY --from=release-info-source /build-info.json /build-info.json

FROM test-builder AS test-info-source
RUN /workspace/target/test-support/release/thala-daemon --build-info > /build-info.json
FROM scratch AS test-build-info
COPY --from=test-info-source /build-info.json /build-info.json

FROM rust:${RUST_VERSION}-bookworm@${RUST_DIGEST} AS replacement-builder
ARG THALA_BUILD_SOURCE_TREE
WORKDIR /workspace
COPY . .
ENV CARGO_TARGET_DIR=/workspace/target/replacement-install
RUN THALA_BUILD_SOURCE_TREE="$THALA_BUILD_SOURCE_TREE" cargo build --release --locked \
      -p thala-daemon --features replacement-install --bin thala-installer

FROM replacement-builder AS replacement-installer-source
RUN set -eu; mkdir -p /out; \
    install -m 0555 /workspace/target/replacement-install/release/thala-installer /out/thala-installer; \
    digest="$(sha256sum /out/thala-installer)"; digest="${digest%% *}"; \
    info="$(/out/thala-installer --build-info)"; \
    printf '{"format_version":1,"binary":"thala-installer","binary_sha256":"%s","build_info":%s}\n' "$digest" "$info" > /out/manifest.json

FROM scratch AS replacement-installer
COPY --from=replacement-installer-source /out/ /

FROM ubuntu:${UBUNTU_VERSION}@${UBUNTU_DIGEST} AS runtime-base
ARG TARGETARCH
ARG UBUNTU_SNAPSHOT
ARG CA_CERTIFICATES_VERSION
ARG NODE_VERSION
ARG NODE_LINUX_X64_SHA256
ARG NODE_LINUX_ARM64_SHA256
ARG RUST_VERSION
ARG CODEX_VERSION
ARG CLAUDE_VERSION
ARG AGY_VERSION
ARG PI_VERSION
ARG COPILOT_VERSION
ARG GH_VERSION
ARG GIT_MIN_VERSION
ARG THALA_FAKE_HARNESSES
ARG THALA_TEST_SUPPORT
LABEL thala.flavor="unset" \
      thala.control-evidence="m5-control-2"
ENV PATH=/opt/harness/bin:/opt/node/bin:/opt/rust/cargo/bin:/opt/thala/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    RUSTUP_HOME=/opt/rust/rustup \
    CARGO_HOME=/opt/rust/cargo
# Bootstrap HTTPS trust from the digest-locked Rust builder image. Every apt
# request, including the CA package, then uses the pinned Ubuntu snapshot.
COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
RUN set -eux; \
    sed -i "s|http://archive.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|https://archive.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|http://security.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|https://security.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|http://ports.ubuntu.com/ubuntu-ports/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g; s|https://ports.ubuntu.com/ubuntu-ports/|https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/|g" /etc/apt/sources.list.d/ubuntu.sources; \
    printf 'Acquire::Check-Valid-Until "false";\nAcquire::Retries "5";\n' > /etc/apt/apt.conf.d/99snapshot; \
    apt-get update; \
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "ca-certificates=${CA_CERTIFICATES_VERSION}" coreutils curl gcc git libc-bin libc6-dev passwd pkg-config procps python3 rsync tini util-linux xz-utils; \
    rm -rf /var/lib/apt/lists/*; \
    mkdir -p /opt/node /opt/rust /opt/thala/bin /opt/harness/bin /opt/harness/libexec /usr/share/thala/harness /etc/thala /state /git /claim /releases /skills /run/thala /run/thala-cred-src; \
    case "$TARGETARCH" in amd64) node_arch=x64; node_sha="$NODE_LINUX_X64_SHA256" ;; arm64) node_arch=arm64; node_sha="$NODE_LINUX_ARM64_SHA256" ;; *) echo "unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; esac; \
    curl --fail --location --silent --show-error "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${node_arch}.tar.xz" --output /tmp/node.tar.xz; \
    printf '%s  %s\n' "$node_sha" /tmp/node.tar.xz | sha256sum --check --status; \
    tar -xJf /tmp/node.tar.xz --strip-components=1 -C /opt/node; \
    rm /tmp/node.tar.xz; \
    ln -s /opt/node/bin/node /usr/bin/node; \
    test -x /usr/bin/tini; test -x /bin/kill; test -x /usr/bin/git; \
    git --version; tini --version; node --version; npm --version; \
    git_version="$(git --version | sed -E 's/^git version ([0-9]+\.[0-9]+).*/\1/')"; \
    git_major="${git_version%%.*}"; git_minor="${git_version#*.}"; \
    if [ "$git_major" -lt 2 ] || { [ "$git_major" -eq 2 ] && [ "$git_minor" -lt "${GIT_MIN_VERSION#*.}" ]; }; then echo "git >= ${GIT_MIN_VERSION} required, got ${git_version}" >&2; exit 1; fi
ARG THALA_BUILD_SOURCE_TREE
LABEL org.opencontainers.image.revision="${THALA_BUILD_SOURCE_TREE}"
ENV THALA_BUILD_SOURCE_TREE=${THALA_BUILD_SOURCE_TREE}
COPY --from=builder /usr/local/rustup /opt/rust/rustup
COPY --from=builder /usr/local/cargo /opt/rust/cargo
# Shared by prod, ci-release and ci-test; root-owned and read-only for every job UID.
COPY --from=cargo-vendor --chown=0:0 /opt/thala/ /opt/thala/
COPY docker/uids.env /usr/share/thala/uids.env
COPY docker/create-accounts.py /usr/share/thala/create-accounts.py
COPY docker/versions.env /usr/share/thala/versions.env
COPY --chown=0:0 --chmod=0444 docker/codex/requirements.toml /etc/codex/requirements.toml
# claude CLI 的 managed settings（Linux 最高優先序）：關閉遙測等非必要外連（M5 出關 P6 F2）。
COPY --chown=0:0 --chmod=0444 docker/claude/managed-settings.json /etc/claude-code/managed-settings.json
COPY docker/generate-default-config.py /usr/share/thala/generate-default-config.py
COPY config/scheduling.json /usr/share/thala/scheduling.json
COPY docker/generate-harness-versions.py /usr/share/thala/generate-harness-versions.py
COPY docker/generate-ci-harness-wrappers.py /usr/share/thala/generate-ci-harness-wrappers.py
COPY docker/ci-fake-gh /usr/share/thala/ci-fake-gh
COPY crates/thala-daemon/harness/codex.json /usr/share/thala/harness/codex.json
COPY crates/thala-daemon/harness/claude.json /usr/share/thala/harness/claude.json
COPY crates/thala-daemon/harness/agy.json /usr/share/thala/harness/agy.json
COPY crates/thala-daemon/harness/pi.json /usr/share/thala/harness/pi.json
COPY crates/thala-daemon/harness/copilot.json /usr/share/thala/harness/copilot.json
RUN <<'SH'
mkdir -p /usr/local/libexec
cat > /usr/local/libexec/thala-builtin-release.py <<'PY'
import hashlib
import json
import pathlib
import re
import subprocess
import sys

root = pathlib.Path(sys.argv[1])
binary = root / 'bin/thala-core'
info = json.loads(subprocess.check_output([str(binary), '--build-info']))
# 正式 migration 目標由同一 image 的 daemon 契約提供。
try:
    contract = json.loads(subprocess.check_output([str(root / 'bin/thala-daemon'), '--build-info']))['schema_contract']
    schema_range = contract['range']
    target = contract['migration_target']
    fields = ('readable_min', 'readable_max', 'writable_min', 'writable_max', 'migrates_to')
    if not isinstance(contract, dict) or set(contract) != {'range', 'migration_target'} or not isinstance(schema_range, dict) or set(schema_range) != set(fields):
        raise ValueError('schema_contract 欄位格式錯誤')
    if type(target) is not int or any(type(schema_range[k]) is not int for k in fields[:-1]) or (schema_range['migrates_to'] is not None and type(schema_range['migrates_to']) is not int):
        raise ValueError('schema_contract 版本格式錯誤')
    versions = [target] + [schema_range[k] for k in fields if schema_range[k] is not None]
    if any(value < 0 or value > (1 << 32) - 1 for value in versions):
        raise ValueError('schema_contract 版本超出 u32 範圍')
    if schema_range['readable_min'] > schema_range['readable_max'] or schema_range['writable_min'] > schema_range['writable_max']:
        raise ValueError('schema_contract 範圍格式錯誤')
    if not schema_range['writable_min'] <= target <= schema_range['writable_max']:
        raise ValueError('migration_target 不在 writable 範圍內')
except (KeyError, TypeError, ValueError, subprocess.CalledProcessError, OSError) as error:
    raise SystemExit(f'thala-daemon schema_contract 無效：{error}')
released = json.loads(subprocess.check_output([str(binary), '--release-manifest']))
if info['build_flavor'] == 'release' and released['schema_version'] != target:
    raise SystemExit(f"thala-core schema {released['schema_version']} 與 migration_target {target} 不符")
if released['schema_version'] < target:
    raise SystemExit(f"thala-core schema {released['schema_version']} 低於 migration_target {target}")
digest = hashlib.sha256(binary.read_bytes()).hexdigest()
source = info['source_tree']
# M2 BuildId::of_candidate(Git { tree, .. }) hashes canonical JSON ["git-tree", tree].
# The build entry supplies HEAD^{tree} only for a clean worktree (M4 r6 ruling).
if source in ('', 'unknown'):
    source_tree = None  # Local development metadata only; seeding refuses it.
elif re.fullmatch(r'[0-9a-f]{40}|[0-9a-f]{64}', source):
    source_tree = hashlib.sha256(json.dumps(['git-tree', source], separators=(',', ':')).encode()).hexdigest()
else:
    raise SystemExit(f'cannot compute BuildId from invalid Git tree {source!r}')
# M4 spec sections 4.6/9.2: daemon protocol is the Core protocol (1), independently
# of the CLI/monitor SUPPORTED_PROTOCOL (2). These are image build constants.
manifest = dict(format_version=1, release=digest[:16], source_tree=source_tree,
                binary_sha256=digest, schema_version=target, daemon_protocol=1,
                monitor_wire=3, envelope_format=1, terminal_contract=1,
                stage_contract=1, build_flavor=info['build_flavor'])
for key in ('daemon_protocol', 'monitor_wire', 'envelope_format', 'terminal_contract', 'stage_contract'):
    if key in released and released[key] != manifest[key]:
        raise SystemExit(f'builtin release {key}={manifest[key]} 與 thala-core --release-manifest 的 {released[key]} 不符')
digests = {path.name: hashlib.sha256(path.read_bytes()).hexdigest()
           for path in sorted((root / 'bin').iterdir()) if path.is_file()}
identity = dict(source_tree=source, binaries=digests,
                harness_versions=json.loads((root / 'harness-versions.json').read_text()))
build_id = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
builtin = root / 'builtin-release'
builtin.mkdir()
(builtin / 'manifest.json').write_text(json.dumps(manifest, sort_keys=True) + '\n')
(builtin / 'image-build-id').write_text(build_id + '\n')
for path in builtin.iterdir():
    path.chmod(0o444)
builtin.chmod(0o555)
PY
chmod 0444 /usr/local/libexec/thala-builtin-release.py
SH
RUN set -eux; \
    chmod -R a-w /opt/rust/rustup /opt/rust/cargo; \
    # The base image ships `ubuntu` at UID/GID 1000, the most common host owner of credential
    # sources; §3.4 requires no container UID to match that owner (F-CRED5), so drop it.
    if getent passwd ubuntu >/dev/null; then userdel --remove ubuntu; fi; \
    if getent group ubuntu >/dev/null; then groupdel ubuntu; fi; \
    THALA_CORE_UID="$(python3 /usr/share/thala/create-accounts.py --print-core-uid)"; \
    python3 /usr/share/thala/create-accounts.py; \
    chown "${THALA_CORE_UID}:${THALA_CORE_UID}" /state; chmod 0700 /state; \
    chmod 0755 /git /claim /releases /skills /run/thala /run/thala-cred-src; \
    python3 /usr/share/thala/generate-default-config.py /usr/share/thala/harness /opt/thala/daemon.default.json; \
    # 同 UID 換版比對用。保留直接部署的 gate 工具及選用的 Copilot 額度命令，不作為啟動設定。
    set -- --same-uid-root /__data__ --same-uid-run /__run__ --program-prefix /__program__ --managed-release; \
    python3 /usr/share/thala/generate-default-config.py /usr/share/thala/harness /opt/thala/daemon.direct.default.json "$@"; \
    python3 /usr/share/thala/generate-default-config.py /usr/share/thala/harness /opt/thala/daemon.direct.copilot.json "$@" --copilot-enable; \
    chmod 0444 /opt/thala/daemon.direct.*.json; \
    ln -sf /opt/thala/daemon.default.json /etc/thala/daemon.json; \
    chmod 0444 /opt/thala/daemon.default.json /usr/share/thala/uids.env /usr/share/thala/versions.env; \
    chmod 0555 /usr/share/thala/ci-fake-gh; \
    chmod -R a-w /usr/share/thala; \
    # COPY --chmod=0444 also stamps the new parent /etc/codex as 0444 (no search bit).
    # discovery and lease UIDs drop CAP_DAC_OVERRIDE and use a private group, so
    # root:root 0640 is unreadable; keep the file 0444 and the directory 0755.
    chown 0:0 /etc/codex /etc/codex/requirements.toml; \
    chmod 0755 /etc/codex; \
    chmod 0444 /etc/codex/requirements.toml; \
    # Same parent-directory fix for the claude managed settings: every job/discovery UID reads it, none writes it.
    chown 0:0 /etc/claude-code /etc/claude-code/managed-settings.json; \
    chmod 0755 /etc/claude-code; \
    chmod 0444 /etc/claude-code/managed-settings.json

# thala health: 0 healthy, 2 degraded (Docker still healthy), 1 unhealthy.
HEALTHCHECK --interval=30s --timeout=10s --start-period=120s --retries=3 CMD ["/bin/sh", "-c", "if [ -f /etc/thala/daemon.json ]; then export THALA_CONFIG=/etc/thala/daemon.json; else export THALA_CONFIG=/opt/thala/daemon.default.json; fi; thala health --quiet; status=$?; case $status in 0|2) exit 0;; *) exit 1;; esac"]

FROM runtime-base AS real-harness
ARG TARGETARCH
RUN mkdir -p /opt/harness && printf '{"private":true}\n' > /opt/harness/package.json
# pi is a physical wrapper (not an npm .bin symlink): it hands the granted key file to pi.
COPY --chmod=0555 docker/harness/pi-wrapper.sh /opt/harness/bin/pi
COPY --chmod=0555 docker/harness/copilot-wrapper.sh /opt/harness/bin/copilot
RUN case "$TARGETARCH" in amd64) npm_arch=x64 ;; arm64) npm_arch=arm64 ;; *) echo "unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; esac && \
    cd /opt/harness && npm install --no-save --no-audit --no-fund @openai/codex@latest @anthropic-ai/claude-code@latest @anthropic-ai/claude-code-linux-${npm_arch}@latest @earendil-works/pi-coding-agent@latest @github/copilot@latest @github/copilot-linux-${npm_arch}@latest && \
    ln -sf ../node_modules/.bin/codex /opt/harness/bin/codex && \
    ln -sf ../node_modules/.bin/claude /opt/harness/bin/claude

FROM runtime-base AS real-tools
ARG TARGETARCH
ARG GH_VERSION
ARG GH_LINUX_AMD64_SHA256
ARG GH_LINUX_ARM64_SHA256
COPY --from=thala-vendor / /tmp/thala-vendor/
RUN set -eux; \
    case "$TARGETARCH" in amd64) gh_arch=amd64; gh_sha="$GH_LINUX_AMD64_SHA256" ;; arm64) gh_arch=arm64; gh_sha="$GH_LINUX_ARM64_SHA256" ;; *) echo "unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; esac; \
    curl --fail --location --silent --show-error "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_${gh_arch}.tar.gz" --output /tmp/gh.tar.gz; \
    printf '%s  %s\n' "$gh_sha" /tmp/gh.tar.gz | sha256sum --check --status; \
    tar -xzf /tmp/gh.tar.gz --strip-components=2 -C /usr/local/bin "gh_${GH_VERSION}_linux_${gh_arch}/bin/gh"; \
    rm /tmp/gh.tar.gz; \
    chmod 0555 /usr/local/bin/gh; \
    mkdir -p /opt/harness-extra; \
    test -f /tmp/thala-vendor/agy; \
    install -m 0555 /tmp/thala-vendor/agy /opt/harness-extra/agy-real; \
    rm -rf /tmp/thala-vendor

# 舊版紀錄的是 wrapper：sha256sum /opt/harness/bin/agy > /opt/thala/agy.sha256
FROM runtime-base AS prod
ARG THALA_FAKE_HARNESSES
ARG THALA_TEST_SUPPORT
ARG THALA_HARNESS_ABSENT=""
LABEL thala.flavor="prod"
LABEL thala.harness-absent="${THALA_HARNESS_ABSENT}"
RUN test "$THALA_FAKE_HARNESSES" = 0 && test "$THALA_TEST_SUPPORT" = 0
COPY --from=builder /workspace/target/release/thala-init /opt/thala/bin/thala-init
COPY --from=builder /workspace/target/release/thala-daemon /opt/thala/bin/thala-daemon
COPY --from=builder /workspace/target/release/thala-core /opt/thala/bin/thala-core
COPY --from=builder /workspace/target/release/thala /opt/thala/bin/thala
COPY --from=builder /workspace/target/release/thala-installer /opt/thala/bin/thala-installer
COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe
COPY --from=builder /workspace/target/release/thala-judgment-proxy /opt/thala/bin/thala-judgment-proxy
COPY --from=real-harness /opt/harness /opt/harness
COPY --from=real-tools /usr/local/bin/gh /usr/local/bin/gh
COPY --from=real-tools /opt/harness-extra/. /opt/harness/bin/
COPY --chmod=0555 docker/harness/agy-wrapper.sh /opt/harness/bin/agy
RUN set -eux; \
    test -x /opt/thala/bin/thala-installer || { echo 'prod image requires thala-installer from WP12' >&2; exit 1; }; \
    python3 /usr/share/thala/generate-harness-versions.py --versions-env /usr/share/thala/versions.env --bin-dir /opt/harness/bin --output /opt/thala/harness-versions.json --production; \
    sha256sum /opt/harness/bin/agy-real > /opt/thala/agy.sha256; \
    python3 /usr/local/libexec/thala-builtin-release.py /opt/thala; \
    chmod 0555 /opt/thala/bin/* /opt/harness/bin/*; \
    chmod 0444 /opt/thala/harness-versions.json; \
    chmod -R a-w /opt/thala /opt/harness
ENTRYPOINT ["/usr/bin/tini", "-s", "--", "/opt/thala/bin/thala-init"]
STOPSIGNAL SIGTERM

FROM runtime-base AS ci-release
ARG THALA_FAKE_HARNESSES
ARG THALA_TEST_SUPPORT
LABEL thala.flavor="ci-release"
LABEL thala.harness-absent=""
RUN test "$THALA_FAKE_HARNESSES" = 1 && test "$THALA_TEST_SUPPORT" = 0
COPY --from=builder /workspace/target/release/thala-init /opt/thala/bin/thala-init
COPY --from=builder /workspace/target/release/thala-daemon /opt/thala/bin/thala-daemon
COPY --from=builder /workspace/target/release/thala-core /opt/thala/bin/thala-core
COPY --from=builder /workspace/target/release/thala /opt/thala/bin/thala
COPY --from=builder /workspace/target/release/thala-installer /opt/thala/bin/thala-installer
COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe
COPY --from=builder /workspace/target/release/thala-judgment-proxy /opt/thala/bin/thala-judgment-proxy
COPY --from=test-builder /workspace/target/test-support/release/thala-fake-harness /opt/harness/libexec/thala-fake-harness
RUN set -eux; \
    python3 /usr/share/thala/generate-ci-harness-wrappers.py --versions-env /usr/share/thala/versions.env --bin-dir /opt/harness/bin; \
    ln -s /usr/share/thala/ci-fake-gh /opt/harness/bin/gh; \
    chmod 0555 /opt/thala/bin/* /opt/harness/libexec/*; \
    python3 /usr/share/thala/generate-harness-versions.py --versions-env /usr/share/thala/versions.env --bin-dir /opt/harness/bin --output /opt/thala/harness-versions.json; \
    python3 /usr/local/libexec/thala-builtin-release.py /opt/thala; \
    chmod 0444 /opt/thala/harness-versions.json; \
    chmod -R a-w /opt/thala /opt/harness
ENTRYPOINT ["/usr/bin/tini", "-s", "--", "/opt/thala/bin/thala-init"]
STOPSIGNAL SIGTERM

FROM runtime-base AS ci-test
ARG THALA_FAKE_HARNESSES
ARG THALA_TEST_SUPPORT
LABEL thala.flavor="ci-test"
LABEL thala.harness-absent=""
RUN test "$THALA_FAKE_HARNESSES" = 1 && test "$THALA_TEST_SUPPORT" = 1
# WP17 fixtures only: scoped C9 entry and a genuinely compiled second Core.
RUN --mount=from=test-builder,source=/workspace,target=/tmp/m5-injection-build,rw \
    --mount=from=test-builder,source=/usr/local/cargo/registry,target=/tmp/m5-injection-registry \
    bash /tmp/m5-injection-build/docker/tests/fixtures/m5-fault-gate/build-ci-injections.sh
COPY --from=builder /workspace/target/release/thala-init /opt/thala/bin/thala-init
COPY --from=test-builder /workspace/target/test-support/release/thala-daemon /opt/thala/bin/thala-daemon
COPY --from=test-builder /workspace/target/test-support/release/thala-core /opt/thala/bin/thala-core
COPY --from=test-builder /workspace/target/test-support/release/thala /opt/thala/bin/thala
COPY --from=test-builder /workspace/target/test-support/release/thala-installer /opt/thala/bin/thala-installer
COPY --from=test-builder /workspace/target/test-support/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe
COPY --from=test-builder /workspace/target/test-support/release/thala-judgment-proxy /opt/thala/bin/thala-judgment-proxy
COPY --from=test-builder /workspace/target/test-support/release/thala-fake-harness /opt/harness/libexec/thala-fake-harness
COPY --from=test-builder /workspace/target/test-support/release/thala-m5-fake-freeze /usr/local/libexec/thala-m5-fake-freeze
COPY --from=test-builder /workspace/target/test-support/release/thala-m5-t0-fixture /usr/local/libexec/thala-m5-t0-fixture
RUN set -eux; \
    python3 /usr/share/thala/generate-ci-harness-wrappers.py --versions-env /usr/share/thala/versions.env --bin-dir /opt/harness/bin; \
    ln -s /usr/share/thala/ci-fake-gh /opt/harness/bin/gh; \
    chmod 0555 /opt/thala/bin/* /opt/harness/libexec/* /usr/local/libexec/thala-m5-fake-freeze /usr/local/libexec/thala-m5-t0-fixture; \
    python3 /usr/share/thala/generate-harness-versions.py --versions-env /usr/share/thala/versions.env --bin-dir /opt/harness/bin --output /opt/thala/harness-versions.json; \
    python3 /usr/local/libexec/thala-builtin-release.py /opt/thala; \
    chmod 0444 /opt/thala/harness-versions.json; \
    chmod -R a-w /opt/thala /opt/harness
ENTRYPOINT ["/usr/bin/tini", "-s", "--", "/opt/thala/bin/thala-init"]
STOPSIGNAL SIGTERM
