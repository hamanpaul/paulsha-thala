### Fixed
- 補齊 `docker/tests/wp4a2-process-probe/Cargo.lock` 中 thala-daemon 缺少的 rustix 依賴（只動 workspace crate 依賴，第三方版本不變），並在 `lint.rs` 新增只讀檔案的 probe 鎖檔與根目錄鎖檔一致性測試。
- `s17c_9_r3_install_recovers_from_transient_etxtbsy` 的嘗試次數改為至少 3 次並確認注入確實發生；`m5_aud5_watch` 時限改為 20 秒，證據檔出現後即以 TERM 結束 watch。
