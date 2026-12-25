### Added
- 新增 cortex live writer 只讀偵測（鎖以 `/proc/locks` 比對、程序命令列、systemd 單元）與 `scan_legacy_roots`，把 d1scan／d1effects 結果與 writer 組成 `LegacyScanRecord`；任一來源無法確認即整體回傳錯誤（M6 D1-2）。
