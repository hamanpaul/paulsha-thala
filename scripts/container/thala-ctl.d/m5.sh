# M5 host 子命令骨架（規格 §11.3、§4.14）：thala-ctl m5 preflight|watch|pair-run、thala-ctl exec-root m5 …。
# WP0 只定義函式；尚未接入 thala-ctl main() 的分派 case，實作與接線由各包完成。
thala_ctl_m5() {
  printf 'FAILED m5（尚未實作；見規格 §11.3）\n'
  return 2
}
