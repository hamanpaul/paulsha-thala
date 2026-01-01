# plan：claim 身分欄位進入 status／derived view（issue #62 N1）

## 根因與證據
- `claims` 表已有 `repo`、`workflow_identity`、`target_branch`、`issue_ref`、`parent_claim_id`、`root_claim_id`（`crates/thala-store/migrations/0001_init.sql`），型別在 `crates/thala-domain/src/claim.rs` 的 `Claim`。
- 但 `crates/thala-domain/src/projection.rs` 的 `ClaimStatusView` 與 `DerivedViewRecord` 在本變更前沒有這些欄位，`derived_view_for` 也不帶出；monitor 的 status 只讀 view，所以 consumer 無法把 claim 對應到 repo、issue 與父子關係。

## 欄位來源與語意
見 `docs/claim-identity-view.md`（七個欄位的來源、語意、舊 view 處理、不提高協定版本的理由）。摘要：
- 欄位全為 additive、optional；Core 在 `derived_view_for` 從同一份 `ClaimFacts` 帶出，monitor 只複製 view 的值，沒有新增推導邏輯。
- 已寫入的舊 view 可反序列化（欄位為 None），下次 Core 重新推導時補上，不 migration、不回填。
- 協定版本維持 3：協定 3 尚未隨 release 發布，#63 與 #62 同版出貨時合併為一次升版。

## tasks
1. 在 `projection.rs` 新增七個 optional 欄位，並由 `derived_view_for` 帶出；Core 與 monitor 複製（已完成）。
2. 為每條 machine gate 驗收新增持久的自動化測試：
   - 驗收「status 帶出七欄且等於 store、無父 claim 時 parent 省略」：`crates/thala-daemon/tests/monitor.rs` 的 `n1_status_carries_claim_identity_equal_to_store_and_omits_absent_parent`，以及經 store 載入、正式推導（`derive_next_step`→`derived_view_for`）、持久化、協定 3 status 的子 claim 案例 `n1_child_claim_identity_flows_from_store_through_derived_view_to_status`（非空 issue、非空 parent、root 不等於自身）。
   - 驗收「舊 view JSON 仍可反序列化、協定仍為 3」：`n1_protocol_three_request_reads_identity_fields_and_old_view_json_still_decodes`、`crates/thala-domain/tests/m5_next_step_view_reasons.rs` 的 `n1_derived_view_carries_claim_identity_and_old_json_decodes`。
3. 文件（`docs/claim-identity-view.md`）與 `changelog.d/claim-identity-view.md`（已完成）。

## 風險
- 舊 view 在重新推導前不帶身分欄位，consumer 需把欄位視為 optional。
