### 新增
- 第 15 步（正式安裝）在 smoke_done 落盤後核對交接條件並寫入 `handoff-marker.json`：不可覆蓋的原子建立、journal 記錄檔案 sha256、兩個故障點續跑不重寫；任何條件不符停在第 15 步（診斷以「交接條件：」開頭）。
- `InstallTargetPort::handoff_artifact` 與 `DirectTargetRecord` 實作：由 `<runtimes>/current` 或 `THALA_IMAGE` 取得 image／binary digest（只讀）。
- run、`--dry-run` 與未開始刪除的 resume 在取得 state 鎖與任何 legacy 操作之前先核對交接證據，缺項即拒絕。
