# 調度策略資料（M6 WP-B0）

格式見 `crates/thala-domain/src/scheduling.rs`，範例 `config/scheduling.json`。依據設計 `docs/m6-design/wp-b0-dynamic-scheduling.md` §3.1。

- `models[]`：`agent_model`、`tier`、`evidence_source`、`evidence_revision`（不得空）、`personas[]`。模型不得重複。
- `role_min_tier`：planner 至少 tier3、builder 至少 tier1（owner 2026-12-05 裁決）；reviewer 必須嚴格高於 builder。
- `profiles.{fast,balanced,stable}`：每個角色的 `tier_order_per_role`（非空、不重複）與 `same_tier_order`。
- `subscriptions`：`max_used_pct`（1..=100）與依序比對的 `concurrency_rules`（`remaining_gte_pct`／`expires_within_secs` 至少一個，`slots`>0）。
- `digest`：canonical JSON 的 SHA-256，同內容同 digest。

**核定範圍**　owner 於 2026-12-12 將 claude 的週額度守門線從 85% 調為 95%。`config/scheduling.json` 使用新 revision `owner-2026-12-12-r1`，其餘沿用 2026-12-07 核定的 `owner-2026-12-07-r1`。codex、copilot、agy 仍為 90%，各模型的 tier 與角色（tier3 只當 planner、reviewer）、三個 profile 的偏好、預設的 `balanced` 與並行格數不變。角色下限依 2026-12-05 的裁決。

[選模與預留的共用規則](m6-design/wp-b0-dynamic-scheduling.md#51-已知週額度)仍要求預留後至少剩 10%，用量也必須低於各訂閱的守門線。例如預留後用量恰為 90% 時，claude 能通過額度檢查，codex 已達守門線。剩餘低於 10% 時，claude 也無法通過。

## 目前行為

策略啟用後才生效：選模（依 profile 的 tier 順序與同 tier 規則）、各訂閱的守門線（`max_used_pct`）、並行格數（`concurrency_rules`）與重選都依啟用的 revision 與 profile 判定。沒有啟用策略時以上都不生效，維持原行為。用 `thala scheduling show` 查看該部署目前啟用的策略。`DaemonConfig.scheduling_policy` 不會自動啟用，啟用只能經 `thala scheduling apply`，停用只能經 `thala scheduling deactivate`。

## 操作

六個命令都是頂層子命令，預設輸出單一 JSON 物件，`--text` 輸出固定文字。

- `thala scheduling validate --file <路徑>`：不開資料庫。依序解析、驗證，再與目前設定交叉驗證，全部問題一次列出（每筆含欄位路徑，例如 `models[3].agent_model`）。harness 的 `dispatch_enabled=false` 只列為警告。
- `thala scheduling show`：唯讀。輸出目前啟用的 revision、`policy_digest`、profile、`activated_seq`、`previous_activated_seq`、`reason`；另輸出 `state_seq`：啟用與停用兩種事件中最大的序號，沒有任何事件時為 `null`（停用後 `active` 為 `null` 但 `state_seq` 仍有值）。沒有啟用策略時 `active` 為 `null`，退出碼 0。
- `thala scheduling history [--limit N]`（預設 20）：唯讀。依序號由新到舊列出策略版本與調度事件。
- `thala scheduling apply --file <路徑> --profile <fast|balanced|stable> --expected-active-seq <序號|none> --reason <文字>`：四個參數都必填。先做 validate 的全部驗證，失敗時不開寫入交易；通過後記錄策略版本並啟用。相同參數重送得到同一啟用序號並標示 `resent`。`--expected-active-seq` 與 `state_seq` 比較。
- `thala scheduling deactivate --expected-active-seq <序號> --reason <文字>`：兩個參數都必填，序號必須是 `show` 目前的 `state_seq`。停用目前啟用的策略；相同請求重送得到同一序號並標示 `resent`。沒有啟用策略、序號不符或維護中時拒絕（退出碼 3），不寫入任何列。`history` 會列出 `policy_deactivated` 事件。

- `thala scheduling daily --date <YYYY-MM-DD> [--utc-offset <±HH:MM>] [--as-of-seq <序號>] [--json|--text]`：唯讀每日彙整；預設偏移為 `+08:00`。

退出碼：0 成功；2 用法錯誤（缺少參數、日期或偏移無效、檔案無法讀取）；3 拒絕（驗證有問題、預期狀態序號不符、每日彙整截止序號大於目前序號或維護中）；4 資料庫操作失敗。

### 切換與退回

升級不會改寫既有 `daemon.json` 或已啟用的策略。預設設定產生器只取策略的模型表和 revision 產生 `capability_tiers`，守門線不在這張表。使用自訂策略時，複製原策略，將 `subscriptions.claude.max_used_pct` 改為 `95` 並指定新的 `revision`。若另在 `daemon.json` 保存策略副本，也要手動同步 `scheduling_policy.subscriptions.claude.max_used_pct` 與 `scheduling_policy.revision`。未設這段可省略。

啟用前請確認策略與本機的模型清單相符。無旗標產生的預設設定未列出隨版策略中的 `pi/claude-sonnet-5-5`，直接驗證會回傳退出碼 3。請使用符合本機設定且經核准的策略，通過驗證並取得授權後再啟用。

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

## 表現統計

`thala scheduling performance [--json|--text]` 是「操作」一節以外的唯讀命令；不需要量測凍結、啟用策略或 job。`as_of_seq` 是最後配置的事實序號，`models` 按 harness、model 排序，只列有已啟動 attempt 的模型；`unattributed_candidates` 是由 git 操作接受而沒有 accepted job 的 candidate 數，不歸任何模型。

各項包含 numerator、denominator、missing；denominator 為 0 代表沒有資料，不是 0%。三種推進率只計 state 不是 ready 的 attempt，排除本機 gate。denominator 是已有 job result 的 attempt，missing 是還沒有結果者；失敗原因不排除額度、登入、逾時與取消。numerator 分別為：

- `planner_progress`：結果 completed 且 acceptance 為 applied，只表示產出格式有效的 plan，不表示被採納。
- `builder_progress`：已接受 candidate 的 accepted job 與 attempt 指向該 attempt。
- `reviewer_progress`：有已接受 evidence 的 origin 指向該 attempt。

以下兩項以已接受的 builder candidate 為單位，歸產生它的模型；因此每個模型的 builder_progress numerator 等於各項 denominator 加 missing。只計 accepted=1 且 subject_kind 是 candidate 或 ship_candidate 的 evidence，後者歸 source candidate；plan、spec、candidate_pair 不計。第一筆依 accepted_seq 最小判定。

- `first_gate_pass`：denominator 是至少有一筆 gate evidence 的 candidate；numerator 是每個 gate_identity 的第一筆均為 pass 的 candidate；missing 是沒有 gate evidence 的 candidate。修補後的新 candidate 另計，同一 candidate 重跑 gate 才通過不算首次通過。gate 尚未跑完時依已有結果計，之後可能改變；串接多個 build stage 時，中間不跑出貨 gate 的 candidate 計入 missing。
- `review_findings`：denominator 是至少有一筆 reviewer evidence 的 candidate；numerator 是各審查 stage 第一筆 evidence 的 findings_json 筆數總和，不分 disposition，可以大於 denominator；missing 是沒有 reviewer evidence 的 candidate。plan 審查及 candidate_pair 兩兩比較不計；generate_select 的 selector 判定算一次沒有發現的審查。

這些資料只供查看，選模不讀。

## 新增模型或 harness

評估、映像、憑證、實際驗證與移除見[完整流程](runbook/add-harness-or-model.md)，這裡只列設定的部分。順序固定，前一步檢查通過才做下一步：

1. adapter 支援（`harness_tables`）：在對應 harness 表的 `models` 加入模型（pi 則在 `api_profiles` 的 `models`）。檢查：`thala scheduling validate --file <策略檔>` 不再出現該模型的 `models[N].agent_model` 問題；新 harness 另需 `dispatch_enabled=true` 才會派工，否則只有警告。
2. `capability_tiers`：在設定的 tier 表加入該模型與 tier。檢查：`thala scheduling validate --file <策略檔>` 沒有 `models[N].tier` 問題（設定有 `capability_tiers` 時，策略 tier 必須與該表相同）。
3. 策略：在新 revision 的 `models` 與（新 harness 時的）`subscriptions` 加入。檢查：`thala scheduling validate --file <策略檔>` 通過後，執行 `thala scheduling apply --file <策略檔> --profile <profile> --expected-active-seq <序號|none> --reason <原因>`，再以 `thala scheduling show` 看到新 revision。
4. 授權：最後才修訂授權，讓需要的 claim 納入該模型：`thala submit --file <Authorization JSON 檔> --revise-authorization <claim>`。`--file` 是完整的 Authorization JSON（不是 SubmitRecord），其 `version` 必須高於該 claim 目前的授權版本。檢查：命令回傳的 `authorization_version` 是新版本（`thala status` 的輸出不含授權模型清單）；之後該 claim 的 job 以 `thala inspect --claim <claim> <job>@<attempt>` 看派工選模紀錄，確認可選到它，以該紀錄為準。

### 新的 harness：先完成 adapter 與免費訊號測試

新的 harness 要先改程式、合併並換版，才能做上面的步驟；完成前 `dispatch_enabled` 保持 `false`。路徑相對於 `crates/thala-daemon/`。

1. adapter：在 `thala_domain::agent::HarnessKind` 加一項並補齊編譯錯誤，新增 `harness/<名稱>.json` 與 `src/agents/<名稱>.rs`。以字串比對的地方不會有編譯錯誤，用 `git grep -n '"agy"' -- crates docker` 逐一檢查。
2. 失敗標記：以去識別的真實輸出測試額度用盡、限流、認證失敗的分類與恢復方式，比照 `tests/agy_quota_markers.rs`。沒有對應標記的失敗是 `unknown`，不會改派。
3. 實際模型：adapter 要能從 harness 的輸出讀到實際執行的模型；讀不到時，完成的 job 會判為 contract violation（`tests/c5.rs`）。
4. 免費訊號：只能用有證據證明不呼叫模型的命令或端點，登記在 `src/agents/mod.rs` 的 `known_free_command_argv`，只改 JSON 會被拒絕。測試比照 `tests/m6_agy_quota.rs`、`tests/m6_copilot_quota.rs`：有效輸入得到數值與重置時間；缺欄位、無效、沒有登入、逾時都是未知；間隔內不重複查詢。沒有免費訊號就不宣告 `free_quota`。
5. 額度與限流的範圍：同訂閱的模型共用額度時，加入 `thala-domain` 的 `SHARED_QUOTA_HARNESSES`（`resource.rs`）；限流要停用整個訂閱時，加入 `provider_of`（`measurement.rs`），否則只停回報的那個模型。
6. 檢查：`cargo test -p thala-daemon --features test-support --test discovery --test trust --test c5` 通過，其中 `s11_12_zero_paid_calls_argv_subset_of_command_table` 要包含新的 harness，證明盤點沒有付費呼叫。


## 暫時授權

暫時授權讓 owner 在一段時間內加入模型或放寬限制，期限到後由 Core 自動還原。

步驟：
1. 先正常送件（新送件不可帶到期條件）。
2. 再以 `thala submit --revise-authorization <claim> --file <Authorization JSON 檔>` 修訂。`--file` 是完整的 Authorization JSON，`version` 必須高於目前版本，並帶有 `expiry`。

`expiry` 的 JSON 形狀：`{"expires_at_unix":1800000000,"restore":{"version":2}}`。`restore` 是 `{"version":N}`（還原到該版本）或 `"with_parent"`（子 claim 專用）。限制：
- 到期時間必須晚於現在，且不可為 0；`version` 的目標必須存在、本身沒有 `expiry`，而且內容符合當前量測凍結（還原時會再查一次）。
- `with_parent` 只用於有 spawn 紀錄的子 claim，期限必須與父授權相同。父授權帶 `expiry` 時，既有的未結案子 claim 會同交易多一個 `with_parent` 版本，期限內新建的子 claim 第一版也帶 `with_parent`；之後子 claim 的修訂必須帶相同的到期條件。

退出碼：條件不合格（沒有可還原的版本、期限已過、目標無效等）是 3，不寫入任何列；格式錯誤（例如期限為 0）是 2。

期限到後，Core 在下一輪處理 claim 之前還原，新增一個內容等於目標版本的新授權版本；`thala scheduling history` 的 `authorization_restored` 事件表示已還原（`detail` 含 `expired_version` 與 `restored_from`），`authorization_restore_skipped` 表示期限內已有更新的版本，還原略過。還原會回到目標版本的全部內容，期限內對其他欄位的修改也一併回到目標版本。

如何延長：在到期前再修訂一次，帶新的期限（`restore` 仍指向原本沒有 `expiry` 的版本）。還原與 owner 修訂以版本號為主鍵，互相不會覆蓋：還原先提交時，owner 以同一版本號寫入會被拒，改用下一個版本號即可；owner 先提交時還原略過。

已存在的 job：未啟動（已預留、尚未開始啟動）的 job，若還原後的授權不再適用，會被取代並重選；已進入啟動流程或已啟動的 job 沿用原綁定，不因自動還原取消。

提前結束或還原後的修訂都是明確修訂，不是自動還原：`cancel_running_on_tighten` 為真時，會取消模型不在新名單內的執行中 job。只想改其他欄位時，要把該模型留在名單內，或等它結束。

把 thala 退回不支援 `expiry` 的舊版前，先確認：沒有未結案的 claim 還在期限內；也沒有期限內建立、尚未結案的子 claim。子 claim 的第一版授權在還原後仍帶 `expiry`，每次載入都會讀它，必須等它結案後再退回。

## 每日彙整

日期依指定 UTC 偏移換算為半開區間 `[start_unix, end_unix)`；偏移限 -12:00 至 +14:00。輸出 `as_of_seq` 是事實截止序號；重跑時將它傳給 `--as-of-seq`，同樣日期與偏移可得到相同結果。當天尚未結束時結果只包含截止序號以前的事實。

當日 attempt 是有 `job_usage` 且終態時間落在區間內的 job；整個 attempt 算在結束當天，沒有終態時間的舊資料不屬於任何一天，本機 gate 不列入。用量依 harness（訂閱名稱）與 model 分組排序；不可觀測的 attempt 計入次數，但不加入 token 合計。全部不可觀測時 token 為 `null`，部分不可觀測時僅加總已觀測部分。

API 花費僅含有 API reservation 的 agent job，按 profile 分組排序；settled 與 overrun 取自用量紀錄，不可觀測時 settled 是預留量。任一金額未知時整組金額為 `null`，並計算未知次數；沒有 API attempt 時為空陣列。不含 `judgment_provider_calls` 的判斷服務費用；claude 回報的金額是換算值而非實際支出，不列入；pi 目前不回報金額，因此花費未知。`null` 表示未知，不是 0；文字格式在用量及花費欄顯示「未知」。

改派數字互相獨立且可能重疊：`after_failure` 是選模紀錄原因為 reassign 的當日 attempt；`slots_full` 是選模紀錄含 SubscriptionSlotsFull 或 ProviderCapacityFull 的當日 attempt，每次最多計一次，代表其他條件合格的候選滿格，不代表它原本排名第一；`reselected` 計算當日重選事件；`reason_unknown_attempts` 是沒有選模紀錄或原因的當日 attempt。選模紀錄無法解析會回錯誤。改派只依紀錄原因計算：限流失敗後換模型，以及整合失敗交回 builder 的重做，其原因都不是 reassign，不計入 `after_failure`；整合修復自己因額度、容量不足或模型不可用失敗後再派的那一次會計入，沿用原模型的重派也計入。退回（含整合失敗）後因原模型不能用而改派的那一次會計入。

拆分計算當日 child claim spawn 列數及不重複父 claim 數。策略只看啟用與停用事件，按序號排序；`policy_changes` 列出當日事件，`policy_at_start` 是日界線之前最後啟用的事件，若最後事件為停用或沒有事件則為 `null`。所有來源都受截止序號限制；選模紀錄與 API reservation 隨所屬 attempt 的用量序號截止。
