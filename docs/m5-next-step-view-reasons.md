# NextStepView 的 blocked_reasons 與 waiting_conditions（M5）

## 語意
- `blocked_reasons`：同一次推導（`derive_next_step`）所得 `NextStep` 中，所有 `NextAction::Blocked { reason }` 的 `BlockedReason`，依 actions 順序排列。
- `waiting_conditions`：同一次推導中，所有 `NextAction::Waiting(condition)` 的 `WaitingCondition`，依 actions 順序排列。
- 兩者皆為 additive、optional：沒有受阻（或等待）時欄位省略（`None`、不序列化），舊資料缺欄位照常反序列化。
- 值由 `thala_domain::projection::next_step_view` 在 Core 推導當下寫入 `DerivedViewRecord.rendered`；monitor 只讀取並原樣回傳（status 的 `ClaimStatusView.rendered` 與 next_step 回覆），不新增任何推導邏輯。
- 欄位加在 `NextStepView` 末端；`ClaimStatusView` 與 `DerivedViewRecord` 既有欄位順序不變。

## 協定版本提高的理由
`NextStepView` 標有 `deny_unknown_fields`。新欄位出現在回覆時，舊版 client 會解碼失敗，因此 monitor 協定版本由 2 提高為 3（`MonitorProtocolVersion(3)`，client 與 server 同步）。舊版本（含 2）的請求收到 `MonitorError::ProtocolMismatch { supported: 3 }`。

新欄位也會寫入 SQLite 的 `derived_views`，舊 daemon 讀到非空欄位會因 `deny_unknown_fields` 解碼失敗。因此 release manifest 的 `monitor_wire`（`thala_daemon::release::MONITOR_WIRE`）同步由 2 提高為 3：新 release 對 `monitor_wire = 2` 的舊 daemon，`release_compat` 回 `RequiresImageUpgrade(MonitorWire { release: 3, daemon: 2 })`，不可熱切（依 m4-spec D-16、FM-24、§9.8）。

## 測試
- `crates/thala-domain/tests/m5_next_step_view_reasons.rs`：受阻與等待 claim 皆以合成 ClaimFacts 執行 Core 推導後比對投影、無受阻或等待時省略、舊 JSON 相容。
- `crates/thala-daemon/tests/monitor.rs`：status 與 next_step 回覆帶出欄位、協定 2 的請求收到 `ProtocolMismatch`。
- `crates/thala-daemon/tests/m5_monitor_wire_release.rs`：新 release 對舊 daemon 回 `RequiresImageUpgrade(MonitorWire)`。

## projection_errors

`projection_errors` 記錄 Core 直接寫入特殊 view 時的投影錯誤；一般推導及終局 view 省略此欄位，舊資料缺欄位可正常讀取。每筆包含 `code`、可選的 `job` 與 `cause_code`、以及不含 planner payload 或 serde 錯誤文字的 `detail`。monitor 只轉送，status 和 next_step 使用同一份投影。doctor 仍是診斷狀態資料問題的入口，此欄位不取代 doctor。

`code` 包含 `facts_unavailable`、`planner_adoption_failed`、`parent_done_cascade_failed`。planner 的 `cause_code` 為 `parse_failed`、`validation_failed` 或 `adoption_failed`；其他情況為 null。consumer 遇到未知 code 或 cause_code 應保留並顯示通用錯誤，不應假設清單永遠封閉。

此變更不提高協定版本的前提是部署時 client 與 daemon 一起升級，且不將新 daemon 寫入的 derived_views 交給舊 daemon 讀取；舊版因 `deny_unknown_fields` 無法解碼帶此欄位的 view，status 會略過該 view。

planner 的 plan 輸出必須符合既有 Plan 契約。收取時若解析失敗，結果記為 `Failed(OutputInvalid)`，並在同一交易只保存淨化後的出錯欄位 JSON pointer，不保存 payload 值或不合規欄位名稱；空字串代表無法定位。doctor 顯示 open claim 最新已收取 planner attempt 的診斷；重試 prompt 僅使用本 stage 最新已收取的 planner attempt，較新 attempt 沒有診斷時不回溯。
