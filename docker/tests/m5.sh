#!/usr/bin/env bash
# M5 WP17 `m5-fault-gate`: unified container fixture entry (spec §12.4 point 2,
# §11.3). One entry point schedules every WP17 container F-case, mirroring the
# wp14.sh / wp9.sh label-pin pattern.
#
# Usage:
#   m5.sh CI_RELEASE_IMAGE CI_TEST_IMAGE [--case F-...]...
#   m5.sh CI_RELEASE_IMAGE CI_TEST_IMAGE --rc-subset --build <build-id>
# Argument or flag errors exit 2. Unknown F-case exits 2. Not-yet-wired
# cases exit 4 (they never PASS). --rc-subset reruns the frozen
# rc_subset_fixtures on --build (F-RC4): both images must be that build. It
# needs THALA_M5_EXIT_DIR and refuses (exit 3) a scenario file. F-EGR8 also
# needs THALA_M5_PROD_IMAGE. A failed subset prints
# `thala-ctl exec release rollback` and exits 4; it does not run that command.
# --case F-RC4 is the fake-build test mode: entries come from a scenario file,
# output stays under rc-subset-test/ and the report never reads it.
#
# NOTE (ownership): this file owns the WP17 container F-codes (F-INJ-*, F-CZ*,
# F-GC*, F-C7R*, F-AUD6, F-AUD11, F-RC4) and, by the 10-27 ruling #5, wires the
# WP15 entry docker/tests/m5_github.py (F-GHR1, F-INT14) as dispatch items only;
# the script itself stays WP15's and is never edited here. Other packages'
# container F-codes (WP7, WP8, WP14, WP6, ...) are added by their own owners or
# the coordinator.
set -euo pipefail

m5_usage() {
  echo "usage: m5.sh CI_RELEASE_IMAGE CI_TEST_IMAGE [--case F-...]... [--rc-subset --build <build-id]" >&2
  echo "  --case F-RC4 scenario mode requires THALA_M5_EXIT_DIR=<m5-evidence>/docs/m5-exit" >&2
  echo "  --rc-subset formal mode also requires THALA_M5_EXIT_DIR" >&2
}

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export script_dir

# --- argument parsing ---
declare -a m5_cases=()
m5_rc_subset=0
m5_build_id=""
declare -a m5_positional=()

while (($#)); do
  case "$1" in
    --case)
      shift || true
      (($#)) || { m5_usage; echo "m5.sh: --case needs a value" >&2; exit 2; }
      m5_cases+=("$1")
      ;;
    --case=*)
      m5_cases+=("${1#--case=}")
      ;;
    --rc-subset)
      m5_rc_subset=1
      ;;
    --build)
      shift || true
      (($#)) || { m5_usage; echo "m5.sh: --build needs a value" >&2; exit 2; }
      m5_build_id="$1"
      ;;
    --build=*)
      m5_build_id="${1#--build=}"
      ;;
    -h|--help)
      m5_usage
      exit 0
      ;;
    --)
      shift
      m5_positional+=("$@")
      break
      ;;
    -*)
      m5_usage
      echo "m5.sh: unknown flag $1" >&2
      exit 2
      ;;
    *)
      m5_positional+=("$1")
      ;;
  esac
  shift
done

# Exactly two images are required.
if ((${#m5_positional[@]} != 2)); then
  m5_usage
  exit 2
fi
m5_release_image="${m5_positional[0]}"
m5_test_image="${m5_positional[1]}"
export m5_release_image m5_test_image

if ((m5_rc_subset == 1 && ${#m5_cases[@]})); then
  echo "m5.sh: --rc-subset does not combine with --case" >&2
  exit 2
fi
if ((m5_rc_subset == 1)) && [[ -z "$m5_build_id" ]]; then
  echo "m5.sh: --rc-subset needs --build <build-id>" >&2
  exit 2
fi
if ((m5_rc_subset == 0 && ${#m5_cases[@]} == 0)); then
  echo "m5.sh: nothing to run; pass --case F-... or --rc-subset" >&2
  exit 2
fi

# --- pin runs to inspected image content (spec §12.4 point 2) ---
export PYTHONDONTWRITEBYTECODE=1

m5_flavor=$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$m5_release_image" 2>/dev/null || true)
if [[ -z "$m5_flavor" ]]; then
  echo "m5.sh: CI_RELEASE_IMAGE $m5_release_image missing thala.flavor label" >&2
  exit 1
fi
m5_release_id=$(docker image inspect --format '{{.Id}}' "$m5_release_image" 2>/dev/null || true)

m5_test_flavor=$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$m5_test_image" 2>/dev/null || true)
if [[ -z "$m5_test_flavor" ]]; then
  echo "m5.sh: CI_TEST_IMAGE $m5_test_image missing thala.flavor label" >&2
  exit 1
fi
m5_test_id=$(docker image inspect --format '{{.Id}}' "$m5_test_image" 2>/dev/null || true)
export m5_release_id m5_test_id
printf 'm5.sh release_id=%s test_id=%s\n' "$m5_release_id" "$m5_test_id"

# --- dispatch table: WP17 container F-codes plus the WP15 F-GHR1/F-INT14 entries ---
# Each value is the executor command (run with `bash -c "$body" <case>`).
# "__UNIMPLEMENTED__" is a placeholder: not wired yet → FAILED, exit 4.
# Future sub-tasks replace a placeholder with a real `docker exec ...` command.
declare -A m5_case_dispatch=(
  [F-T0-1]='python3 -I "$script_dir/m5_t0.py" --case F-T0-1 --release "$m5_release_id" --test "$m5_test_id"'
  [F-T0-2]='python3 -I "$script_dir/m5_t0.py" --case F-T0-2 --release "$m5_release_id" --test "$m5_test_id"'
  [F-T0-3]='python3 -I "$script_dir/m5_t0.py" --case F-T0-3 --release "$m5_release_id" --test "$m5_test_id"'
  [F-T0-4]='python3 -I "$script_dir/m5_t0.py" --case F-T0-4 --release "$m5_release_id" --test "$m5_test_id"'
  [F-INJ-01]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-01'
  [F-INJ-02]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-02'
  [F-INJ-03]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-03'
  [F-INJ-04]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-04'
  [F-INJ-05]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-05'
  [F-INJ-06]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-06'
  [F-INJ-07]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-07'
  [F-INJ-08]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-08'
  [F-INJ-09]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-09'
  [F-INJ-10]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-10'
  [F-INJ-11]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.inj11_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-INJ-11'
  [F-INJ-12]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-INJ-12'
  [F-INJ-13]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-INJ-13'
  [F-CZ1]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-CZ1'
  [F-CZ2]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-CZ2'
  [F-CZ3]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-CZ3'
  [F-CZ4]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-CZ4'
  [F-CZ6]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_trial_driver as d; sys.exit(d.container_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-CZ6'
  [F-GC2]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-GC2'
  [F-GC4]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-GC4'
  [F-C7R2]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_fault_gate as d; sys.exit(d.target_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-C7R2'
  [F-C7R3]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_fault_gate as d; sys.exit(d.target_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-C7R3'
  [F-C7R7]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_fault_gate as d; sys.exit(d.target_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-C7R7'
  [F-AUD6]='python3 -I -c "import sys; sys.path.insert(0, sys.argv[1]); import m5_fault_gate as d; sys.exit(d.aud6_fixture(*sys.argv[2:]))" "$script_dir" "$m5_release_image" "$m5_test_image" F-AUD6'
  [F-AUD11]='python3 -I "$script_dir/m5_fault_gate.py" host "$m5_release_image" "$m5_test_image" --case F-AUD11'
  [F-GHR1]='python3 -I "$script_dir/m5_github.py" "$m5_release_image"'
  [F-INT14]='python3 -I "$script_dir/m5_github.py" "$m5_release_image" --int14'
  [F-SEC2]='if [[ -n "${THALA_M5_EXIT_DIR:-}" ]]; then sec2_out_dir="$THALA_M5_EXIT_DIR"; else sec2_out_dir="$(mktemp -d)"; printf "F-SEC2 output: %s\n" "$sec2_out_dir"; fi; sec2_container_args=(); if [[ -n "${THALA_CONTAINER:-}" ]]; then sec2_container_args=(--container "$THALA_CONTAINER"); fi; if python3 -I "$script_dir/m5_sec2.py" --release "$m5_release_image" "${sec2_container_args[@]}" --out "$sec2_out_dir"; then :; else sec2_rc=$?; case "$sec2_rc" in 2|3) exit "$sec2_rc" ;; *) exit 4 ;; esac; fi'
  [m5_wp18_probe_sampler_smoke]='if [[ -n "${THALA_M5_EXIT_DIR:-}" ]]; then smoke_out_dir="$THALA_M5_EXIT_DIR"; else smoke_out_dir="$(mktemp -d)"; printf "m5_wp18_probe_sampler_smoke output: %s\n" "$smoke_out_dir"; fi; if python3 -I "$script_dir/m5_probe_sampler_smoke.py" --release "$m5_release_image" --container "${THALA_CONTAINER:-thala-runtime}" --out "$smoke_out_dir/probe-sampler-smoke.json"; then :; else smoke_rc=$?; case "$smoke_rc" in 2|3) exit "$smoke_rc" ;; *) exit 4 ;; esac; fi'
  [F-RC4]='THALA_M5_RC_SCENARIO="${THALA_M5_RC_SCENARIO:-$script_dir/fixtures/m5-fault-gate/rc-subset-scenario.json}" python3 -I "$script_dir/m5_fault_gate.py" rc-subset --release "$m5_release_image" --test "$m5_test_image" --release-id "$m5_release_id" --test-id "$m5_test_id" --case F-RC4'
)

# dispatch_case <case-id>: known-but-unwired → FAILED / exit 4; unknown → exit 2.
dispatch_case() {
  local case_id="$1"
  local body="${m5_case_dispatch[$case_id]:-}"
  if [[ -z "$body" ]]; then
    echo "m5.sh: unknown case $case_id" >&2
    exit 2
  fi
  if [[ "$body" == "__UNIMPLEMENTED__" ]]; then
    echo "FAILED $case_id not_implemented"
    exit 4
  fi
  bash -c "$body" "$case_id"
}

# --rc-subset reruns frozen rc_subset_fixtures. Failure prints rollback and exits 4.
if ((m5_rc_subset == 1)); then
  python3 -I "$script_dir/m5_fault_gate.py" rc-subset \
    --release "$m5_release_image" \
    --test "$m5_test_image" \
    --release-id "$m5_release_id" \
    --test-id "$m5_test_id" \
    --build "$m5_build_id"
  exit $?
fi

for m5_case in "${m5_cases[@]}"; do
  dispatch_case "$m5_case"
done
