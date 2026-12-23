# 調度策略資料（M6 WP-B0）

格式見 `crates/thala-domain/src/scheduling.rs`，範例 `config/scheduling.json`。依據設計 `docs/m6-design/wp-b0-dynamic-scheduling.md` §3.1。

- `models[]`：`agent_model`、`tier`、`evidence_source`、`evidence_revision`（不得空）、`personas[]`。模型不得重複。
- `role_min_tier`：planner 至少 tier3、builder 至少 tier1（owner 2026-12-05 裁決）；reviewer 必須嚴格高於 builder。
- `profiles.{fast,balanced,stable}`：每個角色的 `tier_order_per_role`（非空、不重複）與 `same_tier_order`。
- `subscriptions`：`max_used_pct`（1..=100）與依序比對的 `concurrency_rules`（`remaining_gte_pct`／`expires_within_secs` 至少一個，`slots`>0）。
- `digest`：canonical JSON 的 SHA-256，同內容同 digest。

**範例值未核定**：三個 profile 的偏好、守門線與動態格數 owner 尚未核定，`config/scheduling.json` 只是範例，不得作為正式環境預設。

## 目前行為

策略啟用後才生效：選模（依 profile 的 tier 順序與同 tier 規則）、各訂閱的守門線（`max_used_pct`）、並行格數（`concurrency_rules`）與重選都依啟用的 revision 與 profile 判定。沒有啟用策略時以上都不生效，維持原行為。正式環境目前沒有啟用策略；`DaemonConfig.scheduling_policy` 不會自動啟用，啟用只能經 `thala scheduling apply`，停用只能經 `thala scheduling deactivate`。

## 操作

五個命令都是頂層子命令，預設輸出單一 JSON 物件，`--text` 輸出固定文字。

- `thala scheduling validate --file <路徑>`：不開資料庫。依序解析、驗證，再與目前設定交叉驗證，全部問題一次列出（每筆含欄位路徑，例如 `models[3].agent_model`）。harness 的 `dispatch_enabled=false` 只列為警告。
- `thala scheduling show`：唯讀。輸出目前啟用的 revision、`policy_digest`、profile、`activated_seq`、`previous_activated_seq`、`reason`；另輸出 `state_seq`：啟用與停用兩種事件中最大的序號，沒有任何事件時為 `null`（停用後 `active` 為 `null` 但 `state_seq` 仍有值）。沒有啟用策略時 `active` 為 `null`，退出碼 0。
- `thala scheduling history [--limit N]`（預設 20）：唯讀。依序號由新到舊列出策略版本與調度事件。
- `thala scheduling apply --file <路徑> --profile <fast|balanced|stable> --expected-active-seq <序號|none> --reason <文字>`：四個參數都必填。先做 validate 的全部驗證，失敗時不開寫入交易；通過後記錄策略版本並啟用。相同參數重送得到同一啟用序號並標示 `resent`。`--expected-active-seq` 與 `state_seq` 比較。
- `thala scheduling deactivate --expected-active-seq <序號> --reason <文字>`：兩個參數都必填，序號必須是 `show` 目前的 `state_seq`。停用目前啟用的策略；相同請求重送得到同一序號並標示 `resent`。沒有啟用策略、序號不符或維護中時拒絕（退出碼 3），不寫入任何列。`history` 會列出 `policy_deactivated` 事件。

退出碼：0 成功；2 用法錯誤（缺少參數、檔案無法讀取）；3 拒絕（驗證有問題、`--expected-active-seq` 與目前狀態序號（`state_seq`）不同並在訊息列出目前序號、維護中）；4 資料庫操作失敗。

### 切換與退回

1. `thala scheduling show` 取得目前 `state_seq`（從未啟用過時用 `none`；停用之後用停用事件的序號）。
2. `thala scheduling validate --file <新策略>` 確認無問題。
3. `thala scheduling apply --file <新策略> --profile <profile> --expected-active-seq <步驟 1 的序號> --reason <原因>`。
4. `thala scheduling show` 確認 revision 與 profile。
5. 退回前一個 revision：以原策略檔重做步驟 1～4，`--expected-active-seq` 填目前序號；`history` 會依序列出三次啟用。已記錄的 revision 內容不可改，要改內容請用新 revision。

### 停用

回到沒有策略的狀態，不需要還原資料庫備份：

1. `thala scheduling show` 取得 `state_seq`。
2. `thala scheduling deactivate --expected-active-seq <state_seq> --reason <原因>`。
3. `thala scheduling show` 確認 `active` 為 `null`；`history` 可見 `policy_deactivated` 事件。

效果：停用後選模、守門線、並行格數與重選都回到沒有策略的行為；已啟動的 job 不受影響。停用前已準備好、帶有策略序號的派工會被視為過期，重新準備後才派出。之後要再啟用，以 `thala scheduling apply` 並把 `--expected-active-seq` 填停用後的 `state_seq`。

## 新增模型或 harness

順序固定，前一步檢查通過才做下一步：

1. adapter 支援（`harness_tables`）：在對應 harness 表的 `models` 加入模型（pi 則在 `api_profiles` 的 `models`）。檢查：`thala scheduling validate --file <策略檔>` 不再出現該模型的 `models[N].agent_model` 問題；新 harness 另需 `dispatch_enabled=true` 才會派工，否則只有警告。
2. `capability_tiers`：在設定的 tier 表加入該模型與 tier。檢查：`thala scheduling validate --file <策略檔>` 沒有 `models[N].tier` 問題（設定有 `capability_tiers` 時，策略 tier 必須與該表相同）。
3. 策略：在新 revision 的 `models` 與（新 harness 時的）`subscriptions` 加入。檢查：`thala scheduling validate --file <策略檔>` 通過後，執行 `thala scheduling apply --file <策略檔> --profile <profile> --expected-active-seq <序號|none> --reason <原因>`，再以 `thala scheduling show` 看到新 revision。
4. 授權：最後才修訂授權，讓需要的 claim 納入該模型：`thala submit --file <Authorization JSON 檔> --revise-authorization <claim>`。`--file` 是完整的 Authorization JSON（不是 SubmitRecord），其 `version` 必須高於該 claim 目前的授權版本。檢查：命令回傳的 `authorization_version` 是新版本（`thala status` 的輸出不含授權模型清單）；之後該 claim 的 job 以 `thala inspect --claim <claim> <job>@<attempt>` 看派工選模紀錄，確認可選到它，以該紀錄為準。
