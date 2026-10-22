# M5 試跑 target 推進骨架（規格 §4.14：thala-ctl advance-target --repo R --branch B --commit C [--introduce-break]）。
# WP0 只定義函式；實作（CAS 與只接受 inject_branch）由 WP17（m5-fault-gate）交付。
thala_ctl_advance_target() {
  printf 'FAILED advance-target（尚未實作；見規格 §4.14）\n'
  return 2
}
