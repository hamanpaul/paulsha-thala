### Fixed
- R102-F19：隔離探針輸入超過 32 KiB 單框上限（並行時 peer 行程多，彩排實測 33500 bytes）會讓 launch 前的 BeforeAgent 探針失敗並記 `probe_error` 隔離事故。改由 daemon 把 peer 清單切成多批、各批各自是一次不超過單框上限的探針呼叫，結果加總為同一份 checkpoint；peer 不截斷、不抽樣、任一批失敗或違規即整體失敗／Leak。完整清單上限為 1 MiB，超過仍 fail-closed，訊息含實際大小、上限與 peer 筆數。探針二進位、wire 格式與 schema 不變。
- R102-F19b：分批時 `self_dirs` 單獨放得進單框、但剩餘空間放不下第一個 peer 的合法輸入曾被誤拒為超量。現在第一批可只含 `self_dirs`，peer 移到後續批；只有單一 peer 自己超過單框才 fail-closed。
