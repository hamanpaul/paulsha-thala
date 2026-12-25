thala_ctl_read_volume_key() {
  local json parsed state_dir
  if thala_ctl_is_direct; then
    state_dir="$(thala_ctl_config_value paths.state_dir)" || return 1
    json="$(cat -- "$state_dir/volume-set.json")" || return 1
  else
    thala_ctl_require THALA_IMAGE
    docker volume inspect thala-git >/dev/null 2>&1 || return 1
    json="$(docker run --rm --network none --entrypoint cat --mount type=volume,src=thala-git,dst=/git,readonly "$THALA_IMAGE" /git/volume-set.json)" || return 1
  fi
  parsed="$(python3 -c '
import json, sys
data = json.loads(sys.argv[1])
key = data["key"]
state = data["state"]
if not isinstance(key, str) or not key or not isinstance(state, str) or not state:
    raise SystemExit(1)
print(key)
print(state)
' "$json")" || return 1
  printf '%s\n' "$parsed"
}

thala_ctl_volume_key() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK volume-key：印出 volume_set=<key> state=<state>\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "volume-key 不接受參數"
  fi
  local parsed key state
  parsed="$(thala_ctl_read_volume_key)" || thala_ctl_failed "volume 不存在或 volume-set.json 無法讀取"
  key="$(printf '%s\n' "$parsed" | sed -n '1p')"
  state="$(printf '%s\n' "$parsed" | sed -n '2p')"
  thala_ctl_ok "volume_set=${key} state=${state}"
}

thala_ctl_direct_volume_key() { thala_ctl_volume_key "$@"; }
