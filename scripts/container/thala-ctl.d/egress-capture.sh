# M5 host 外連紀錄骨架（規格 §11.2、§4.14：thala-ctl m5 egress-capture start|stop|status）。
# WP0 只定義函式；實作（conntrack、SNI、audit/egress 輸出）由 WP8（m5-isolation-egress）交付。
thala_ctl_egress_capture() {
  printf 'FAILED egress-capture（尚未實作；見規格 §11.2）\n'
  return 2
}
