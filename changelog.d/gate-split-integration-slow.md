### 變更
- integration gate 升為 revision 4：以 `--skip` 略過九項耗時測試；新增 ship-required 的 `integration-slow` gate（revision 1）專跑這些測試，兩個 gate 可並行；新增 `m6_gate_split` 防漏測試，確認被略過的測試都由 integration-slow 執行。
