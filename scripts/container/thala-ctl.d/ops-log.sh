# M5 ops 稽核 hook（規格 §4.14、§13.4「ops hook」）。
# thala-ctl main() 在分派前呼叫 thala_ctl_ops_hook "$cmd" "$@"；WP0 只佔位（不改行為），
# WP5（m5-interventions-audit）實作 declared_purpose 固定產生、THALA_OP_ID 傳遞與 ops 簽收。
thala_ctl_ops_hook() {
  return 0
}
