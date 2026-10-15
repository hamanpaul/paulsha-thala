# thala-ctl 共用函式（WP0b 骨架）。子命令檔由各包新增於本目錄。
not_implemented() {
  echo "thala-ctl: $1: 尚未實作" >&2
  return 2
}
