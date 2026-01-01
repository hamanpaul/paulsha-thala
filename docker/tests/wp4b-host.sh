#!/usr/bin/env bash
# Deterministic host regressions; no Docker daemon, credentials, or real HOME.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export HOME="$work/home" THALA_HOST_ROOT="$work/host" THALA_CONTAINER=fixture THALA_IMAGE=candidate
mkdir -p "$HOME" "$THALA_HOST_ROOT" "$work/source/claude"
printf secret > "$work/source/claude/.credentials.json"
export THALA_CREDENTIAL_SOURCE="$work/source"
for file in "$root"/scripts/container/thala-ctl.d/*.sh; do source "$file"; done
thala_ctl_disk_guard_check() { :; }
failed=0
check() {
  if ( "$2" ) > "$work/out" 2>&1; then printf 'PASS %s\n' "$1";
  else printf 'FAIL %s\n' "$1"; cat "$work/out"; failed=1; fi
}
probe() {
  docker() {
    [[ "$*" == *'--entrypoint bash'* && "$*" != *'--restart'* ]] || return 1
    cat >/dev/null
    printf 'api=ok\nhidepid=0\ncap=eb\nsocks=0\n'
  }
  thala_ctl_preflight_check
}
check F-IMG7-one-shot-probe probe
skills_readonly() {
  thala_ctl_mount_args
  [[ "${THALA_CTL_MOUNT_ARGS[*]}" == *'dst=/skills,readonly'* ]]
}
check F-CTL6-skills-readonly skills_readonly
stop_output() {
  thala_ctl_exec_raw() {
    if [[ "$*" == 'drain status --json' ]]; then echo '{"active_jobs":0,"pending_git_operations":0,"gates":[]}'; else echo opened=true; fi
  }
  docker() { echo fixture; }
  local out
  out="$(thala_ctl_down)"
  [[ "$out" == OK* ]]
}
check F-CTL2-stop-stdout stop_output
exec_docker_failure() {
  docker() { echo 'Error: No such container' >&2; return 1; }
  local out code=0
  out="$(thala_ctl_exec_mapped status 2>&1)" || code=$?
  [[ "$code" == 4 && "$out" == FAILED* ]]
}
check F-CTL2-docker-exec-exit-1 exec_docker_failure
exec_config() {
  docker() {
    [[ "$*" == *'/opt/thala/daemon.default.json'* && "$*" == *'/etc/thala/daemon.json'* ]] || return 1
    echo healthy
    return 100
  }
  [[ "$(thala_ctl_exec_raw health)" == healthy ]]
}
check F-INIT6-exec-default-config exec_config
init6_state_restore() {
  local init6_runtime=fixture program
  mkdir -p "$work/init6-run"
  printf '{"format_version":1,"runtime_instance_id":"fixture","state":"running","daemon_starts":7,"window_restarts":0,"last_exit":null,"updated_unix":1}\n' > "$work/init6-run/init-health.json"
  cp "$work/init6-run/init-health.json" "$work/init6-original.json"
  # Execute the actual fixture's first case, mapping only its tmpfs into a tempdir.
  program="$(python3 - "$root/docker/tests/wp4a1-deferred.sh" <<'PY'
import pathlib, sys
source = pathlib.Path(sys.argv[1]).read_text()
print(source.split('  # Case 1: restarts_exhausted -> health exits 1\n', 1)[1].split('  # Case 2: delayed ready', 1)[0])
PY
)"
  docker() {
    [[ "$1" == exec ]] || return 1
    shift
    if [[ "$1" == -u ]]; then shift 2; fi
    [[ "$1" == fixture ]] || return 1
    shift
    if [[ "$1" == /opt/thala/bin/thala ]]; then return 1; fi
    [[ "$1 $2" == 'python3 -c' ]] || return 1
    shift 2
    python3 - "$work/init6-run" "$@" <<'PY'
import sys
program = sys.argv[2].replace('/run/thala/', sys.argv[1] + '/')
sys.argv = ['-c', *sys.argv[3:]]
exec(compile(program, '<F-INIT6 fixture>', 'exec'))
PY
  }
  eval "$program"
  cmp "$work/init6-run/init-health.json" "$work/init6-original.json"
}
check F-INIT6-restores-valid-init-record init6_state_restore
missing_volume() {
  docker() {
    if [[ "$1 $2" == 'volume inspect' ]]; then return 1; fi
    echo mounted >> "$work/mounted"
    echo '{"key":"key","state":"complete"}'
  }
  local code=0
  thala_ctl_read_volume_key >/dev/null || code=$?
  [[ "$code" != 0 && ! -e "$work/mounted" ]]
}
check F-CTL4-volume-query-no-create missing_volume
parent_symlink() {
  mkdir -p "$work/outside" "$THALA_HOST_ROOT/creds"
  ln -s "$work/outside" "$THALA_HOST_ROOT/creds/claude"
  local code=0
  (thala_ctl_sync_creds --harness claude) > "$work/sync-out" || code=$?
  [[ "$code" == 3 && ! -e "$work/outside/.credentials.json" ]]
}
check F-CTL6-credential-parent-symlink parent_symlink
entry_symlink() {
  rm -f "$THALA_HOST_ROOT/creds/claude"
  mkdir -p "$work/outside" "$THALA_HOST_ROOT/creds/claude"
  ln -s "$work/outside" "$THALA_HOST_ROOT/creds/claude/.credentials.json"
  local code=0
  (thala_ctl_sync_creds --harness claude) > "$work/sync-out" || code=$?
  [[ "$code" == 3 && -z "$(ls -A "$work/outside")" ]]
}
check F-CTL6-credential-entry-symlink entry_symlink
claude_wrapper_login() {
  local wdir="$work/wrapper-test" bin="$work/wrapper-test/bin" venv="$work/wrapper-test/versions.env"
  mkdir -p "$bin"
  printf 'CLAUDE_VERSION=1.2.3\nCODEX_VERSION=2.0.0\nAGY_VERSION=3.0.0\nPI_VERSION=4.0.0\n' > "$venv"
  python3 "$root/docker/generate-ci-harness-wrappers.py" --versions-env "$venv" --bin-dir "$bin"
  [[ -x "$bin/claude" ]] || return 1
  [[ "$("$bin/claude" --version)" == '1.2.3 (Claude Code)' ]] || return 1
  local fake_home="$work/wrapper-test/home"
  mkdir -p "$fake_home"
  local out
  out="$(HOME="$fake_home" "$bin/claude" auth status)"
  [[ "$out" == '{"loggedIn": false}' ]] || return 1
  mkdir -p "$fake_home/.claude"
  printf '{"token":"xyz"}' > "$fake_home/.claude/.credentials.json"
  out="$(HOME="$fake_home" "$bin/claude" auth status)"
  [[ "$out" == '{"loggedIn": true}' ]] || return 1
}
check F-CTL6-claude-wrapper-discovery-login claude_wrapper_login
seed_contract() {
  # Run the candidate's container program against temp paths with real git.
  mkdir -p "$work/seed-source" "$work/git" "$THALA_HOST_ROOT/config"
  git -C "$work/seed-source" init -q -b main
  printf head > "$work/seed-source/file"
  git -C "$work/seed-source" add file
  git -C "$work/seed-source" -c user.name=fixture -c user.email=fixture@example.invalid commit -qm base
  git -C "$work/seed-source" branch aaa
  printf changed >> "$work/seed-source/file"
  git -C "$work/seed-source" -c user.name=fixture -c user.email=fixture@example.invalid commit -qam head
  git -C "$work/seed-source" bundle create "$work/fixture.bundle" --all
  printf '{"repo_dir":"/git/repo","core_uid":[%s,%s]}\n' "$(id -u)" "$(id -g)" > "$work/default.json"
  docker() {
    [[ "$*" == *'volume inspect'* ]] && return 0
    [[ "$1" == run ]] || return 1
    local -a args=() tail=()
    local found=0 arg
    for arg in "$@"; do
      if (( found )); then tail+=("$arg"); fi
      [[ "$arg" != "$THALA_IMAGE" ]] || found=1
    done
    # Map only container fixture paths; execute the candidate script unchanged otherwise.
    python3 -c 'import sys; s=sys.stdin.read(); s=s.replace("/git",sys.argv[1]).replace("/bundle",sys.argv[2]).replace("/etc/thala/daemon.json",sys.argv[3]).replace("/opt/thala/daemon.default.json",sys.argv[4]); print(s)' \
      "$work/git" "$work/fixture.bundle" "$work/absent-config.json" "$work/default.json" > "$work/seed-program"
    # Config paths need the same virtual /git mapping.
    printf '{"repo_dir":"%s/repo","core_uid":[%s,%s]}\n' "$work/git" "$(id -u)" "$(id -g)" > "$work/default.json"
    if [[ "${tail[0]:-}" == -s ]]; then bash "$work/seed-program" "${tail[@]:2}";
    else python3 "$work/seed-program" "${tail[@]:1}"; fi
  }
  thala_ctl_seed_repo "$work/fixture.bundle"
  [[ -d "$work/git/repo/.git" && ! -e "$work/git/fixture" ]] || return 1
  thala_ctl_seed_repo --if-same "$work/fixture.bundle"
  [[ "$(git -C "$work/git/repo" rev-parse HEAD)" == "$(git -C "$work/seed-source" rev-parse HEAD)" ]]
}
check F-CTL4-seed-default-config-and-bundle-HEAD seed_contract
build_contract() {
  export THALA_IMAGE_TARGET=ci-release
  export THALA_CTL_DIR="$root/scripts/container"
  export THALA_TEST_INSTALLER="$work/image-installer"
  cat > "$THALA_TEST_INSTALLER" <<'INSTALLER'
#!/usr/bin/env bash
printf '{"build_flavor":"release","source_tree":"0123456789012345678901234567890123456789"}\n'
INSTALLER
  git() {
    case "$*" in
      *status*) return 0;;
      *rev-parse*) echo 0123456789012345678901234567890123456789;;
    esac
  }
  docker() {
    case "$1" in
      build)
        local arg dest="" iid="" previous=""
        for arg in "$@"; do
          if [[ "$previous" == --output ]]; then dest="${arg#*dest=}"; fi
          if [[ "$previous" == --iidfile ]]; then iid="$arg"; fi
          previous="$arg"
        done
        if [[ -n "$dest" ]]; then
          printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}' > "$dest/build-info.json"
        else
          printf '%s\n' sha256:fixture > "$iid"
          echo 'docker build output'
        fi;;
      inspect) return 1;;
      image)
        if [[ "$*" == *'json .Config.Labels'* ]]; then printf '%s\n' '{"thala.daemon-protocol":"1","thala.monitor-wire":"3","thala.schema-range":"5..=6"}';
        elif [[ "$*" == *flavor* ]]; then echo ci-release;
        elif [[ "$*" == *builtin-release* ]]; then echo release-id;
        else echo 0123456789012345678901234567890123456789; fi;;
      run)
        if [[ "$*" == *'--entrypoint /opt/thala/bin/thala-daemon'* ]]; then printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}';
        elif [[ "$*" == *'--entrypoint /bin/cat'* ]]; then printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_version":6}';
        elif [[ "$*" == *'--entrypoint cat'* ]]; then cat "$THALA_TEST_INSTALLER";
        elif [[ "$*" == *'--entrypoint sha256sum'* ]]; then sha256sum "$THALA_TEST_INSTALLER";
        else return 1; fi;;
      tag) return 0;;
      *) return 1;;
    esac
  }
  export -f git docker
  local out
  out="$(thala_ctl_build --tag candidate)"
  [[ "$out" == OK* && -x "$THALA_HOST_ROOT/bin/thala-installer" ]] || return 1
  cmp "$THALA_HOST_ROOT/bin/thala-installer" "$THALA_TEST_INSTALLER"
}
check F-CTL2-build-extracts-verified-installer build_contract
decimal_watermark() {
  [[ "$(thala_ctl_gib_bytes 0.2)" == 214748364 ]]
}
check F-DOC9-decimal-hysteresis decimal_watermark
mount_directory_modes() {
  thala_ctl_stable_dir "$THALA_HOST_ROOT/mode-skills"
  [[ "$(stat -c %a "$THALA_HOST_ROOT/mode-skills")" == 755 ]]
}
check F-INIT6-core-readable-mount-directory mount_directory_modes
runtime_tmpfs_mode() {
  thala_ctl_run_args
  [[ "${THALA_CTL_RUN_ARGS[*]}" == *'/run/thala:rw,nosuid,nodev,mode=0755'* ]]
}
check F-INIT6-runtime-health-directory-protected runtime_tmpfs_mode
installer_mismatch_preserves_previous() {
  local saved="$work/saved-installer" kind code
  cp "$THALA_HOST_ROOT/bin/thala-installer" "$saved"
  for kind in digest flavor source; do
    docker() {
      if [[ "$*" == *'--entrypoint sha256sum'* ]]; then
        if [[ "$kind" == digest ]]; then printf '%064d  installer\n' 0;
        else sha256sum "$work/bad-installer"; fi
      elif [[ "$*" == *'--entrypoint /opt/thala/bin/thala-daemon'* ]]; then printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}';
        elif [[ "$*" == *'--entrypoint /bin/cat'* ]]; then printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_version":6}';
        elif [[ "$*" == *'--entrypoint cat'* ]]; then cat "$work/bad-installer";
      else return 1; fi
    }
    if [[ "$kind" == flavor ]]; then
      cat > "$work/bad-installer" <<'INSTALLER'
#!/bin/sh
echo '{"build_flavor":"test_support","source_tree":"tree"}'
INSTALLER
    else
      cat > "$work/bad-installer" <<'INSTALLER'
#!/bin/sh
echo '{"build_flavor":"release","source_tree":"wrong"}'
INSTALLER
    fi
    code=0
    (thala_ctl_extract_installer candidate tree ci-release) > "$work/rejected" 2>&1 || code=$?
    [[ "$code" == 3 ]] || return 1
    cmp "$saved" "$THALA_HOST_ROOT/bin/thala-installer" || return 1
    [[ -z "$(find "$THALA_HOST_ROOT/bin" -name '.thala-installer.*')" ]] || return 1
  done
}
check F-CTL2-installer-mismatch-keeps-existing installer_mismatch_preserves_previous
disk_volume_probe() {
  export THALA_IMAGE=candidate
  docker() {
    case "$1" in
      volume)
        if [[ "$*" == *'inspect my-vol'* ]]; then return 0; fi
        return 1
        ;;
      run)
        if [[ "$*" == *'--entrypoint df'* && "$*" == *'type=volume,src=my-vol,dst=/probe,readonly'* ]]; then
          printf '   Avail\n950000000\n'
          return 0
        fi
        return 1
        ;;
      *) return 1;;
    esac
  }
  export -f docker
  local free
  free="$(thala_disk_free_bytes "/var/lib/docker/volumes/my-vol/_data")"
  [[ "$free" == "950000000" ]] || return 1
  free="$(thala_disk_free_bytes "my-vol")"
  [[ "$free" == "950000000" ]] || return 1
}
check F-DOC9-volume-probe-via-container disk_volume_probe
exit "$failed"

