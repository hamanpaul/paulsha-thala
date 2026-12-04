# NextStepView 的 blocked_reasons 與 waiting_conditions（M5）

## 語意
- `blocked_reasons`：同一次推導（`derive_next_step`）所得 `NextStep` 中，所有 `NextAction::Blocked { reason }` 的 `BlockedReason`，依 actions 順序排列。
- `waiting_conditions`：同一次推導中，所有 `NextAction::Waiting(condition)` 的 `WaitingCondition`，依 actions 順序排列。
- 兩者皆為 additive、optional：沒有受阻（或等待）時欄位省略（`None`、不序列化），舊資料缺欄位照常反序列化。
- 值由 `thala_domain::projection::next_step_view` 在 Core 推導當下寫入 `DerivedViewRecord.rendered`；monitor 只讀取並原樣回傳（status 的 `ClaimStatusView.rendered` 與 next_step 回覆），不新增任何推導邏輯。
- 欄位加在 `NextStepView` 末端；`ClaimStatusView` 與 `DerivedViewRecord` 既有欄位順序不變。

## 協定版本提高的理由
`NextStepView` 標有 `deny_unknown_fields`。新欄位出現在回覆時，舊版 client 會解碼失敗，因此 monitor 協定版本由 2 提高為 3（`MonitorProtocolVersion(3)`，client 與 server 同步）。舊版本（含 2）的請求收到 `MonitorError::ProtocolMismatch { supported: 3 }`。release manifest 的 `monitor_wire` 屬 release 相容軸，不在本變更範圍。

## 測試
- `crates/thala-domain/tests/m5_next_step_view_reasons.rs`：欄位等於同一次推導的集合、無受阻或等待時省略、舊 JSON 相容。
- `crates/thala-daemon/tests/monitor.rs`：status 與 next_step 回覆帶出欄位、協定 2 的請求收到 `ProtocolMismatch`。
