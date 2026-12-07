- 新增共用週額度門檻 `quota_reservation_gate`（thala-domain）：預留後剩餘 = R - S - Q、預留後用量 = 100 - 預留後剩餘，允許條件為預留後剩餘 >= 10 且 G 未設定或預留後用量 < G；以寬整數計算、不用飽和減法，拒絕原因保留 R、S、Q、G 原始數值。週額度 unknown 時不做任何數值比較（含 G），維持可用並在 trace 標示 `quota_unknown` 與「本次未評估數值守門線」。
- 選模（`fallback_trace_with_demand`，`fallback_trace` 為不帶需求的相容入口）與交易預留（`subscription_reservation_check`，write.rs 呼叫；`subscription_reservation_ok` 為相容入口）都呼叫它；S 依訂閱身分彙總、每個開放預留只計一次，可先投影釋放指定舊 JobRef。呼叫端本張一律傳 G 未設定。`next_step` 的主要選模（`decide_availability` 呼叫處）與其 trace 重建改走 `decide_availability_with_quota_gate`，使 `fallback_trace` 與推導保持一致，並依 stage persona 帶入預留比例 Q：`ResourceFacts.reservation_quota_pct`（新增，可缺；daemon 載入 facts 時填入 `DaemonConfig.quota_reservation_pct`，與 write.rs 交易預留同一來源），缺項才退回 `default_reservation_quota_pct`（planner 2、builder 5、reviewer 3）。設定值不同於預設時（例如 builder=25、R=30）選模與交易預留都拒絕，有測試 `configured_reservation_quota_is_the_single_source_for_selection`，因此 R=20、S=6、builder Q=5 時選模與交易預留都拒絕該訂閱。`FallbackTrace` 新增 `quota_gate_notes`（可缺）。
- 既有測試期望變更：
  - `thala-domain/tests/m4_domain_types.rs` `subscription_reservation_reports_slot_and_weekly_quota_limits`：改前 `Err(QuotaReservedBelowThreshold { subscription })`；改後 `Err(QuotaRefused { subscription, refusal })`（refusal 帶 R=15、S=3、Q=3、預留後剩餘 9）。理由：拒絕原因須保留原始數值；是否拒絕的結果不變。
  - `thala-domain/tests/m4_domain_types.rs` `fallback_trace_treats_missing_snapshots_as_available_and_waiting_as_a_stop` 末段（R=15、同訂閱開放預留 S=10、Q=0）：改前 `selected == Some(codex)` 且 `!entered_api`；改後 `selected == Some(pi)` 且 `entered_api`。理由：預留後剩餘 5% 低於 10%，交易預留會拒絕該訂閱，選模不應再選中它（本張修正的不一致）。
  - `thala-store/src/write.rs` `weekly_threshold_refusal_names_subscription_remaining_threshold_and_times`：只改錯誤值的建構（同上新變體），斷言不變。
  - `thala-domain/tests/invalidation_matrix.rs` `s12_4_freshness_class_correctness_requires_recheck`：週額度輸入改前 12、改後 16（快照變數 `quota_12` 改名 `quota_16`），其餘斷言不變。理由：選模現在扣除 builder Q=5，12% 預留後剩 7% 低於 10%，該訂閱會被排除；16% 仍可用，保留「可用→不可用」的測試意圖。
  - 型別命名改為符合 naming lint 的後綴：`QuotaDemandFacts`、`QuotaRefusalReason`、`QuotaGateOutcome`；上列測試中出現的舊名同步更名，斷言不變。
  - 其餘測試檔因 `FallbackTrace` 新增欄位，僅在 struct 字面值補 `quota_gate_notes: Vec::new()`，斷言不變。

- 既有測試 `f_pi6_fallback_trace_selected_matches_next_step_derivation` 改變：改前以 `fallback_trace`（Q=0）對照推導；改後以 `fallback_trace_with_demand` 帶入與推導相同 persona 的 Q。理由：推導依 persona 帶入 Q，Q=0 時在 R-S 落於 [10,10+Q) 會與推導分歧，造成間歇失敗。
  - `m5_chd12_allowed.json` 已登記該 proptest 條目。

- 修正：`next_available_model`（主模型被跳過後的退路選模）與 `m5_builder_currently_available`／`m5_reviewer_model_available` 改用 `decide_availability_with_quota_gate`（含既有預留與該 persona 的 Q），不再選中交易預留會拒絕的同訂閱模型；新增測試 `b4_fallback_quota_gate_tests`（未修改既有斷言）。
