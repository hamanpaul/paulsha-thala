# M6 WP-B0 動態調度設計（r2）

> 本文件是 M6 規格（`docs/m6-spec.md`）§4.4 要求的「設計先行」定稿，經對抗審查通過並已併入 owner 2026-12-05 的裁決（見文末）。審查紀錄在編排目錄。文中以 `~` 表示操作者家目錄，`<編排目錄>` 表示主 agent 的編排目錄，`../paulsha-cortex/` 表示與本 repo 同層的 cortex repo。
>
> 實作與本文不同的地方列在 §13，以該節為準。

## 1. 範圍與設計結論

本設計依 `docs/m6-spec.md` r16 §4 修訂。r2 只處理第 1 輪審查的 B1～B6、三項刪減，以及既有 migration fixture claim 的相依關係。

設計將資格篩選、策略排序、判斷採納與交易預留接在既有流程上。必要新增工作如下：

- 版本化的策略、角色下限與模型候選資料。
- 選模與預留共用的額度及容量計算。
- 訂閱滿格時的條件改派。
- attempt 凍結、Ready 對帳與原子重選。
- 選模原因、策略切換及到期還原紀錄。
- D3、D6～D10 的接線與驗收。

動態調度擋 M6 出關，不擋交接。登入失效只採用真實 job 的失敗。實戰表現資料只累積與顯示。語意失敗及 `Unknown` 不得透過換模型重試。依據：`docs/m6-spec.md:647–652`。

本輪查核基準：

```text
git branch --show-current
feature/m6-dogfood-3

git rev-parse HEAD
6e459bab4b75ca852c86a02787e3d059e59a9047

git status --porcelain=v1
（無輸出）
```

本輪只讀取設計、規格與程式。未修改檔案、執行測試、存取網路、操作服務或讀取憑證及環境檔內容。下列測試均為實作驗收設計，不是本輪通過結果。

本文的程式路徑相對於 repo 根目錄。標示「新增」的檔案、欄位及操作都是提案。

## 2. 現有能力與修改邊界

| 項目 | 已查證的現況 | 本次處理 |
|---|---|---|
| agy 額度失敗 | `crates/thala-daemon/harness/agy.json:10–25` 區分 quota 與 rate limit；`tests/agy_quota_markers.rs:7–39` 有恢復分類測試。 | 沿用辨識與 fixture，補端到端接線。 |
| 可用性與有效期 | `crates/thala-domain/src/resource.rs:119–134` 是共用判定表；`:166–266` 分別處理週額度與 5h 視窗。 | 沿用判定與合併規則。 |
| tier 與 reviewer 保留 | `capability.rs:14–49` 已有 tier 及證據型別；`next_step.rs:6661–6730` 已檢查 reviewer tier 與 builder 保留。 | 補角色下限與共用守門線，不重寫演算法。 |
| 訂閱預留 | `resource.rs:285–333` 已扣除開放預留與本次需求。 | 將相同計算前移至選模，加入設定的守門線。 |
| 派工交易 | `crates/thala-store/src/write.rs:3631–3806` 在同交易檢查容量並寫入 job、ledger 與訂閱預留。 | 補版本重查及具體拒絕原因。 |
| Ready 對帳 | `core_loop.rs:843–885` 重新推導後呼叫對帳；`job.rs:1033–1096` 以新舊 binding 決定 supersede。 | 先判斷凍結是否失效，避免重播重新輪替。 |
| 未啟動預留釋放 | `write.rs:6325–6429` 已有 supersede 與釋放鏈。 | 沿用交易內 helper，組成原子重選。 |
| 執行中取消 | `core_loop.rs:489–535` 呼叫取消判定；`agent.rs:1033–1054` 直接使用最新授權。 | 辨別暫時授權自動到期，保留明確收緊等既有取消行為。 |
| 規模過大詢問 | `plan_review.rs:51–65、144–154` 已有按 plan digest 綁定的詢問；`harvest.rs:1265–1266` 阻止採納。 | 沿用未授權分支，只補有 allowance 卻缺少子 claim 宣告的檢查。 |
| 表現資料 | `crates/thala-store/src/facts/m5.rs:2895–2944` 已彙整首次審查資料。 | 補 D9 查詢，不接回選模排序。 |

上表未寫完整路徑的領域檔案位於 `crates/thala-domain/src/`；daemon 檔案位於 `crates/thala-daemon/src/`。

目前選模先選模型，再於資源階段檢查可用性與容量。依據：`next_step.rs:5295–5351、5522–5647`。因此，本次必須調整候選建立順序，不能只增加排序比較器。

## 3. 策略、守門線與模型名單

### 3.1 策略資料

新增 `config/scheduling.json` 作為輸入檔。Core 驗證後，將完整內容與 digest 保存到 SQLite。執行期選模讀取 DB 中已生效的版本。

```text
schema_version
revision

models[]
  agent_model
  tier
  evidence_source
  evidence_revision
  personas[]

role_min_tier
  planner
  builder
  reviewer

profiles
  fast
  balanced
  stable
    tier_order_per_role
    same_tier_order

subscriptions[subscription]
  max_used_pct?
  concurrency_rules[]
    remaining_gte_pct?
    expires_within_secs?
    slots

active_profile
```

`models[]` 的能力欄位沿用 `ModelCapabilityRecord`。現有型別已要求模型、tier、證據來源與證據版本。依據：`crates/thala-domain/src/capability.rs:33–49`。

`role_min_tier` 是資格下限。`tier_order_per_role` 是通過資格後的偏好。策略不得降低角色下限或 reviewer 的既有要求。

fast、balanced、stable 的差異由資料決定。程式不把名稱解讀成固定模型、價格或速度。

新增此入口是為了滿足策略與模型名單資料化，以及執行期切換可重播的要求。需求依據：`docs/m6-spec.md:315、338、353`。

### 3.2 保留 adapter 支援宣告

模型資料保留各自的責任：

| 資料 | 責任與依據 |
|---|---|
| harness `models` | adapter 宣告的支援範圍，欄位見 `crates/thala-daemon/src/agents/mod.rs:96–104`。 |
| 策略 `models[]` | 本策略可選的模型、角色與能力資料。 |
| claim `allowed_agent_models` | claim 授權範圍，見 `crates/thala-domain/src/authorization.rs:26–38`。 |
| M5 量測 roster | 已凍結的量測輸入，見 `crates/thala-daemon/src/cli_m5/trial_preflight.rs:628–629`。 |

選模取策略候選、adapter 宣告支援、角色與 claim 授權的交集。

**刪除 r1 由策略候選覆寫 harness `models` 的步驟。** 策略只能選取既有支援範圍中的模型，不能自行擴張支援範圍。

這項刪除有直接程式依據：discovery 只複製 `table.models`，沒有獨立驗證模型支援能力。依據：`crates/thala-daemon/src/discovery.rs:2193–2199`。

設定產生器目前有兩條相關路徑：

- 預設 tier 名單寫在 `docker/generate-default-config.py:444–452`。
- 量測輸入會覆寫 tier、API 設定及 harness 模型名單，位置是 `:511–524`。

動態策略接線可沿用產生器的讀檔與驗證方式，但不得以策略候選覆寫 adapter 支援宣告。既有 M5 量測與歷史凍結資料維持原契約。

新增模型仍須先更新 adapter 支援宣告與必要實作，再提供能力證據、策略資料及 claim 授權。宣告支援不等於已證明真實 job 可執行；執行結果仍須符合 C5。

### 3.3 守門線與並行分級

`max_used_pct` 使用整數百分比，表示允許使用到的比例。

- 已知週額度時，到達設定比例就拒絕新預留。
- 未設定時，沿用預留後週剩餘至少 10% 的門檻。
- 5h 視窗沿用「耗盡才暫時不可用」的規則。
- unknown 的確定行為見 §5.2，不另外產生阻擋門檻。

並行規則依序比對，第一個符合的規則生效。紀錄保存命中的規則索引與格數。

沒有符合規則，或所需額度、到期時間未知時，沿用固定 `concurrency_limits`。命中的訂閱格數仍受授權、全域及 provider 上限約束。現有上限入口：`crates/thala-daemon/src/launch.rs:989–1009`、`crates/thala-store/src/write.rs:3705–3715`。

額度跨過並行分級界線，只影響新預留。既有預留不因新格數縮減而重新競爭。這是 D2 的要求，依據：`docs/m6-spec.md:339`。

到期排序及分級只使用額度到期時間。不得把登入期限或觀測 TTL 當成額度到期日。

### 3.4 驗證與操作

沿用 r1 的操作提案：

1. `thala scheduling validate <file>`：驗證資料與交叉引用。
2. `thala scheduling apply <file> --profile <name>`：保存內容並切換版本。
3. `thala scheduling show`：顯示生效內容、digest 與版本。
4. `thala scheduling history`：查詢切換原因與序號。

驗證拒絕以下輸入：

- 重複模型、不存在的 profile 或訂閱。
- 缺少角色下限、能力證據版本或必要排序資料。
- 非法比例、格數或重複 tier。
- 超出 adapter 宣告支援範圍的策略模型。

錯誤輸入不取代有效版本。同一操作重送必須冪等。切換沿用主 agent 的控制權限；monitor 只查詢。

## 4. §4.2 選模順序與程式落點

新增 `crates/thala-domain/src/scheduling.rs`，容納策略型別、排序及純函式。共用可用性、額度與容量計算留在 `resource.rs`。

固定流程：

1. **建立合格候選。**  
   檢查授權、角色、adapter 支援、最低 tier、獨立性、可用性及守門線。語意修復與 `Unknown` 重試限制為原模型。

2. **檢查 builder 的 reviewer 保留。**  
   沿用 `m5_tier_exclusion` 與 `builder_keeps_reviewer_headroom`，讓 reviewer 候選也通過角色、可用性及守門線。

3. **套用策略與到期排序。**  
   訂閱先於 API。同級候選先比較額度到期時間，再套用策略的同級規則。

4. **完成既有判斷詢問與採納。**  
   將合格候選交給 `AgentModelSelection`。保留 `promote`、`AskMainAgent` 與確定性 fallback。

5. **在派工交易內重查並預留。**  
   確認策略、授權、候選資格、容量及預算仍成立。提交時凍結結果。

既有判斷流程會檢查輸出是否在候選集合內，也可能要求主 agent 處理。依據：`crates/thala-domain/src/next_step.rs:5300–5351`。本設計不增加 auto-adopt。

| 程式位置 | 修改責任 |
|---|---|
| `thala-domain/src/scheduling.rs`，新增 | 策略資料、排序及選模協調。 |
| `thala-domain/src/resource.rs` | 選模與預留共用的資源判定。 |
| `thala-domain/src/next_step.rs` | 固定選模順序，保留判斷採納分支。 |
| `thala-domain/src/job.rs` | 修改 `reconcile_pending_ready`，辨別沿用凍結與必要重選。 |
| `thala-store/src/facts.rs` | 讀取策略、凍結 trace 及指定舊 JobRef 的釋放後資源投影。 |
| `thala-store/src/write.rs` | 交易重查、預留、拒絕分類與原子重選。 |
| `thala-daemon/src/core_loop.rs` | 先辨別凍結狀態，再準備選模、對帳與重選。 |
| `thala-daemon/src/launch.rs` | 交易內確認凍結版本與啟動資格。 |

表中路徑均位於 `crates/`。

現有 `next_available_model` 備援路徑也必須改呼叫共用流程。否則備援可能繞過策略或角色下限。現有位置：`next_step.rs:5560–5627`。

## 5. 選模與預留使用同一門檻

### 5.1 已知週額度

定義：

- `R`：有效週剩餘比例。
- `S`：同訂閱所有未釋放預留的總和。
- `Q`：本次角色的預留比例。
- `G`：設定的 `max_used_pct`。

```text
預留後剩餘 = R - S - Q
預留後用量 = 100 - 預留後剩餘

允許新預留：
  預留後剩餘 >= 10
  且未設定 G，或預留後用量 < G
```

計算使用足夠寬的整數。拒絕原因須保留原始數值，不能以飽和減法掩蓋不足量。

選模與交易預留呼叫同一個純函式。兩者可以使用不同時間取得的 facts，但不能使用不同公式。

例如 `R=20、S=6、Q=5`，結果為 9%。選模就應排除該訂閱。

目前 trace 直接使用觀測比例；預留檢查另外扣除既有預留與需求。依據：`crates/thala-domain/src/resource.rs:370–410、303–333`。

### 5.2 unknown 額度

unknown 明確沿用 `AvailableQuotaUnknown`：

1. 不把 unknown 當成零額度。
2. 不因 unknown 而等待或排除該訂閱。
3. 不執行需要 `R` 的數值守門線比較，包括已設定的 `G`。
4. 繼續檢查授權、登入、CLI、冷卻、5h 耗盡、容量與預算。
5. 正常寫入 slot 及角色預留，供後續觀測與釋放使用。
6. trace 記錄 `quota_unknown`，並標示本次未能評估數值守門線。

因此，`G=80%` 而週額度 unknown 時，選模與預留都不以這條數值守門線拒絕。紀錄不得宣稱已證明用量低於 80%。

現行可用性在比例缺失時回傳 `AvailableQuotaUnknown`；預留檢查只在已知數值不足時拒絕。依據：`resource.rs:119–134、326–333`。計畫也明定 unknown 視為可用，依據：`docs/refactor-plan-v0.3.10.txt:1547、1557`。

這個分支直接放進共用函式，不讓選模與交易端各自解讀。

### 5.3 預留只計一次

1. 依訂閱身分彙總，不依模型重複彙總。
2. 每個開放預留只計一次。
3. 新選模加入一次 `Q`。
4. 檢查既有預留時，不再加入自己的 `Q`。builder 的 reviewer 保留檢查（§4 第 2 步）也不計入該 builder job 自己的預留。
5. 重選預覽先投影釋放指定舊 JobRef，再加入新需求。
6. API 與 claim budget 沿用既有預留及釋放鏈。

訂閱預留目前以 `(job_id, attempt)` 為主鍵。依據：`crates/thala-store/migrations/0005_m4.sql:11–24`。

角色預留預設為 planner 2、builder 5、reviewer 3 個百分點。依據：`crates/thala-daemon/src/config.rs:329–334`。它們不是實際 token 用量。

### 5.4 觀測與預留的保守重疊

M4 已接受「觀測含進行中 job 的部分消耗，開放預留仍全額扣除」的保守行為。依據：`docs/m4-spec.md:2389–2391`。

本設計消除同一預留被重複列入，不推測觀測已包含多少預留消耗。D2 是否要求消除這種觀測重疊，保留於 owner 裁決。

## 6. 同級排序、到期優先與 API 最後

排序順序：

1. 訂閱與 API 分開處理。
2. 訂閱候選依角色的 tier 偏好排序。
3. 同 tier 且同樣合格時，較早到期的額度優先。
4. 沒有到期差異時，套用策略的同級規則。
5. 最後以穩定模型識別解決完全同分。

同級規則沿用 r1 提案：有效剩餘比例較高者優先，或最近較少被選者優先。

輪替只由成功提交的預留推進。tick 推導、查詢、失敗交易及既有 attempt 的重播不得推進輪替。

成功預留後的對帳見 §8.3。

API 候選只有在訂閱依序不適用後才開啟。進入 API 前須確認：

- 授權允許 API fallback。
- 模型符合角色、tier 與獨立性。
- profile 有效且預算足夠。
- 沒有必須原地等待的限流。
- 沒有可用且有空格的合格訂閱。

API 最後的原因是訂閱優先及額外計費邊界。每次進入 API 都要記錄各訂閱不適用的原因。計畫依據：`docs/refactor-plan-v0.3.10.txt:1529–1557`。

語意修復可沿用前次合法使用的同一 API 模型，不重新開啟跨模型競選。現有入口：`crates/thala-domain/src/next_step.rs:5256–5275`。

## 7. 滿格改派與失敗恢復

### 7.1 派工拒絕原因

目前容量與訂閱預留拒絕都可能被合併成 `CapacityFull`。依據：`crates/thala-store/src/write.rs:3707–3733`。

改為可區分的原因：

| 原因 | 行為 |
|---|---|
| 單一訂閱滿格 | 有其他合格訂閱空格時改派。 |
| 全域或 worktree 滿 | 等待。 |
| API provider 滿 | 等待，不切換計費 profile。 |
| 已知週額度或守門線不符 | 排除該訂閱，重新選模。 |
| RPM／TPM 限流 | 等待 retry-after，不以改派繞過。 |
| API 預算不足 | 排除該 API 候選，記錄預算原因。 |
| 停派或隔離守門 | 停止本次派工。 |

全部合格訂閱都只是暫時滿格時，沿用 r1 的等待處理。D5 要求有合格空格時改派，未要求因訂閱忙碌增加 API 花費。需求依據：`docs/m6-spec.md:342`。

### 7.2 滿格改派步驟

1. 選模預覽排除滿格訂閱。
2. 在其餘訂閱完成 reviewer 保留與排序。
3. 派工交易重查容量。
4. 競爭造成滿格時，回傳具體訂閱與原因。
5. Core 取得新 facts 後重新推導。
6. 提交前的競爭不建立失敗 job，也不消耗重試次數。

同訂閱的不同模型共用 slot 與額度。換同訂閱模型不能避開滿格。

claude 的 unifiedWindows 與 codex 的 codex 限額觀測屬於同一訂閱，因此在讀取時共用週與 5 小時的最新觀測，保存的列不合併。agy 的模型分屬不同額度組，copilot 由寫入端提供各模型額度，pi 沒有額度快照，均不適用。限流重試時間、登入狀態與 CLI 存在狀態不共用。

### 7.3 真實 job 失敗

| FailureClass | 處理 |
|---|---|
| `WeeklyQuotaLow`、`WeeklyQuotaExhausted` | 可改派。策略啟用時，若原模型額度恢復且沒有其他合格候選，允許選回。選回並預留後，其他模型恢復不會取代該 job。 |
| `ModelUnavailable`、`ModelMismatch` | 可改派。 |
| `Capacity` | 可改派，計入 §7.4 的上限；有合格訂閱空格時改派，其他合格訂閱都滿格時等待，沒有其他模型能接時再派原模型 |
| `RateLimited` | 因冷卻排除模型，改選或等待。 |
| `Auth` | 標為不可用，寫 doctor，等憑證更新。 |
| `Sandbox`、`ExecutorConfig` | 沿用既有受阻與修復入口。 |
| `Timeout`、`ProcessCrash` | 保留既有重試契約。 |
| 語意類、`Unknown` | 保持原模型，耗盡後交主 agent。 |
| 退回（gate、審查、整合失敗；candidate 被退回，產生它的 job 已完成） | 原模型能用時沿用（`SemanticRepair` 指向原 job）；不能用時改派（`Reassign`，原模型不列入候選）。滿格與限流不算不能用，維持等待。 |

既有分類依據：`crates/thala-domain/src/job.rs:504–519`。agy quota 與 rate limit 的現有反例見 `crates/thala-daemon/tests/agy_quota_markers.rs:12–16`。

### 7.4 重試上限

現行 `retry_counts[stage]` 計入 `Retry` 與 `Semantic`，未納入 `Reassign`。依據：`next_step.rs:2555–2575`、`docs/m1-spec.md:1405`。

沿用 r1 的修正提案：

- 同 stage 的實際失敗跨模型累計。
- 納入 D5 允許改派的真實失敗。
- 預留競爭及未啟動重選不計失敗。
- 沿用 JobRef 去重，重播不增加次數。

是否改為跨 stage 的 claim 總上限，保留於 owner 裁決。

## 8. attempt 凍結、Ready 對帳與原子重選

### 8.1 凍結內容

成功預留時，在既有 `job_selection_traces` 保存：

- 選中 harness、model 與 API profile。
- 策略 digest、profile 與啟用序號。
- 授權版本與 digest。
- tier 表及 adapter 支援宣告的版本或 digest。
- 額度觀測序號。
- 命中的守門線、並行規則及格數。
- 預留需求與排序依據。

現有 store 已能按 JobRef 讀取 trace。依據：`crates/thala-store/src/facts.rs:3288–3300`。

授權版本及 job binding 不可原地改寫，trace 也不可更新或刪除。依據：

- `migrations/0001_init.sql:55–65、182–184`。
- `migrations/0005_m4.sql:228–231`。

以上 migration 位於 `crates/thala-store/`。

### 8.2 狀態規則

| 狀態 | 判定 | 策略、守門線設定或暫時授權到期後 |
|---|---|---|
| 未預留 | 尚未提交 dispatch job 與預留。 | 依新資料選模。 |
| 已預留、未啟動 | current Ready，且無 launch pending。 | 同交易釋放並重選。 |
| 啟動中 | 有 launch pending。 | 沿用原綁定。 |
| 執行中 | `Launched`。 | 沿用原綁定。 |

依據：`docs/m6-spec.md:326–332`。

額度觀測更新、輪替位置改變，以及 D2 的並行分級跨線，不單獨構成既有預留的重選理由。它們影響新預留；執行前仍須遵守既有可用性與安全檢查。

### 8.3 先判斷凍結，再做 Ready 對帳

目前 Core 對 pending Ready 重新推導候選，再比較 binding。比較沒有策略與授權版本。依據：[Core 對帳入口](crates/thala-daemon/src/core_loop.rs:843)、[binding 比較](crates/thala-domain/src/job.rs:1033)。

修改既有 `reconcile_pending_ready` 與呼叫順序：

1. 讀取 current Ready 的凍結 trace 與 launch pending。
2. 有 launch pending 時，保留既有執行恢復與 stage hold。
3. 尚未啟動時，先比較策略啟用序號、守門線設定與授權版本。
4. 沒有需要重選的變更時，沿用已提交 JobRef、模型與預留。
5. 需要重選時，交給 §8.4～§8.5，不先獨立提交 supersede。
6. plan、stage 或輸入失效等既有對帳理由，繼續由原流程處理。

沿用凍結時，不重新排序該 attempt、不重問選模判斷，也不推進輪替。view 使用已提交的 binding 與 trace，不能混入新推導的模型或原因。

策略或授權版本改變時，即使新策略仍選中同一模型，也必須走規定的重選交易，不能只以模型相同決定沿用。

既有 `capacity_neutral_facts` 會中和部分容量與額度訊號，位置是 `job.rs:1225–1253`。它不能代替凍結版本判定，也不能當成下節的精確釋放投影。

### 8.4 交易外預覽與判斷

重選必須先指定舊 JobRef。交易外建立「等效於釋放該舊預留後」的 facts 投影：

1. 確認舊 job 是 current Ready，且無 launch pending。
2. 在投影中排除該 JobRef 的開放訂閱預留與 slot。
3. 投影其未啟動 claim budget 及 API 預留的釋放效果。
4. 讓舊 job 不再佔住本次替代選模的 stage。
5. 保留其他 job 的預留、容量與預算。
6. 加入一次新需求，執行 §4 的完整流程。

這是記憶體投影，不先修改 DB。投影必須與既有 supersede 釋放鏈的資源效果一致，不能把整張 claim 或整個訂閱的預留全部移除。

例如週剩餘 16%，舊預留 5%，新需求 5%，投影後結果是 11%。不能把舊預留再扣一次而得到 6%。

準備結果保存以下重驗資料：

- 舊 JobRef 與重選原因。
- 策略、授權及相關資料版本。
- 釋放投影所用的預留、容量與預算。
- 排序後候選集合及判斷輸入 digest。
- 既有判斷流程的結果。

判斷服務只在交易外呼叫。新增這個投影契約，是為了讓交易外判斷與交易內預留面對相同候選，避免反覆回滾或錯用判斷。

### 8.5 同交易提交重選或等待

新增 `reselect_ready_job` store 入口：

1. 開啟 Immediate 交易。
2. 重查舊 job 仍 current Ready，且沒有 launch pending。
3. 重查重選原因仍成立。
4. 以最新 facts 建立同一份釋放投影。
5. 重算候選與資源條件，核對交易外準備結果。
6. 輸入過期時回滾，交 Core 重新準備。
7. 呼叫既有 `supersede_ready_job_tx` 釋放舊預留。
8. 依準備結果寫入後繼 job，或寫入等待／詢問原因。
9. 提交交易。

結果分三種：

| 判斷結果 | 同交易提交內容 |
|---|---|
| 有合法選中模型 | 舊預留釋放、新 JobRef、全部新預留、凍結 trace 與舊新連結。 |
| 沒有合法候選 | 舊預留釋放及等待原因，不建立新 job。 |
| `AskMainAgent` | 舊預留釋放及詢問原因，不建立新 job，也不保留舊格數。 |

等待主 agent 時，舊 job 已被取代，不能再啟動。後續沿用既有問題處理與重新推導入口，不另建選模核准流程。

目前 `JudgmentFallback` 不支援單純 `Approve`。依據：`crates/thala-domain/src/decision.rs:318–323`。因此，主 agent 調整相關授權或判斷設定後，必須重新推導並重驗候選；不得把普通核准當成指定模型的授權。

任何寫入失敗都回滾整筆交易。只有合法的等待或詢問結果，才允許提交「釋放而未建立新 job」。交易內不得呼叫判斷服務。

預算釋放沿用既有 helper。現有 API 釋放、冪等與回滾測試見 `crates/thala-store/tests/wp3_store_api.rs:592–685`。

### 8.6 與啟動競爭

重選與 `begin_launch` 共用 SQLite Immediate 序列化邊界。現有啟動交易入口：`crates/thala-daemon/src/launch.rs:787–865`。

- 啟動先取得資格時，重選不得釋放預留。
- 重選先提交時，舊啟動準備必須被拒絕。
- 新策略先提交時，尚未取得啟動資格的舊版本準備必須轉回重選。
- 重播同一重選請求，只能得到同一後繼或既有等待結果。
- 程序存活未確認時，不得因策略變更釋放預留。

現有 `supersede_ready_job_if_current` 只檢查 current Ready，沒有排除 launch pending。依據：`crates/thala-store/src/write.rs:6056–6072`。本次不得直接使用該 wrapper 代替上述重查。

## 9. 免費額度、冷卻與登入失效

### 9.1 額度來源

claude 與 codex 沿用 job 輸出。現有分派入口：`crates/thala-daemon/src/harvest.rs:3053–3063`。

agy 與 copilot 需要新增已查證的免費來源與解析。目前：

- 免費命令白名單拒絕全部 `FreeQuota`，見 `agents/mod.rs:410–426`。
- discovery 沒有把 `FreeQuota` 結果轉成額度資料，見 `discovery.rs:2243–2249`。

以上路徑位於 `crates/thala-daemon/src/`。

每個來源交付：

1. 免費性依據。
2. 去識別的真實輸出 fixture。
3. 有效值、缺欄位與無效輸入測試。
4. 既有 `QuotaWindowRecord` 與有效期接線。

agy 的確切 argv、copilot 端點及格式仍為待查。本輪未執行網路或真實額度查詢，不以猜測格式完成 D3。

Copilot 使用 `https://api.github.com/copilot_internal/user` 唯讀 GET；此請求不帶 prompt、不呼叫模型，依 M6 D3 使用免費訊號，Thala 的 token 是否獲端點接受尚未證實。回應的 `premium_interactions.unlimited` 與 `percent_remaining` 換算已用百分比，頂層 `quota_reset_date_utc` 提供重置時間；月額度記入週視窗，允許超用不代表免費額度可用。同一盤點暫存根目錄與 harness 的查詢至少間隔 300 秒，失敗亦計入。只有宣告 `free_quota` 才查詢；新容器設定使用 `--copilot-enable` 宣告，既有安裝需手動在 `daemon.json` 的 copilot 表加入 `free_quota`。agy 仍待接線。本段取代前文「白名單拒絕全部 FreeQuota」、「沒有轉成額度資料」及「端點及格式仍為待查」中關於 copilot 的部分。

agy 使用 `agy -p /usage --output-format json` 查詢額度。依真實回應，`num_turns` 與 `usage.total_tokens` 皆為 0，不呼叫模型，屬免費訊號；若任一值大於 0，表示該版本把 `/usage` 當 prompt 執行、已不免費，同一程序內對該（暫存根目錄、harness）不再執行。回應有兩組四個 bucket：`gemini-weekly`、`gemini-5h` 對應名稱以 `gemini-` 開頭的模型，`3p-weekly`、`3p-5h` 對應以 `claude-` 或 `gpt-` 開頭的模型；其他名稱不屬於任何一組，沒有觀測，沒有模型的組不輸出。兩個視窗都有效才有觀測，缺任一個則整組未知、另一組照常。換算：`remaining_fraction` 小於 0 當 0，乘 100 後無條件捨去，已用百分比為 100 減去它；缺漏、非數字或大於 1 為無效。`reset_time` 以 UTC 時間格式解析，缺漏或格式不符為未知；`remaining_fraction` 等於 1（視窗尚未開始）時一律不存重置時間，因為該時間是取得時刻加 5 小時、會隨查詢往後移，照存會讓每次盤點每個模型都多一列快照。間隔與上限：同一暫存根目錄與 harness 至少間隔 300 秒，失敗亦計入；單次執行上限 10 秒，不佔並行格數；私有 HOME 缺少 `credential_files` 列的登入檔時不執行；執行期間不持有額度快取鎖。出貨的 agy 是 wrapper、沒有提示就以 78 結束，因此只對這一組參數直接轉給 agy-real，其他沒有提示的呼叫仍拒絕。宣告方式：只有在 `daemon.json` 的 agy 表加入 `free_quota`（值固定為 `["/usage"]`）才查詢，宣告值本身不會被執行，由盤點程式展開成完整 argv；完整 argv 含 launch_argv 的 token，會被免費命令檢查拒絕。出貨表與設定產生器不改，既有安裝需手動加入；退回舊版前要先移除該宣告。快照不保存來源：agy 的 `source` 由週與 5 小時視窗的觀測時間推得（相同為 `free_command`、週較舊為 `null`、其他為 `real_job_event`）。本段取代前文關於 agy 的「確切 argv 仍為待查」、「仍待接線」及「白名單拒絕全部 FreeQuota」。

codex 的額度用盡由程式判讀，不靠 `harness/codex.json` 的標記表（既有安裝的 `daemon.json` 保存舊標記表，升級不會重新產生）。只有結束碼不是 0 的 codex job 才判讀，且只採用 stdout 中 `turn.failed` 事件的 `/error/message`；頂層 `error` 事件與其他事件內的文字都不採用。訊息必須以「You've hit your usage limit」開頭（U+2019 先換成直式撇號）；接著是「 for 」代表只限制單一模型，判為 `ModelUnavailable`、沒有觀測。重置時間取「ry again at 」之後的文字，只接受「Dec 27th, 2026 7:01 AM」與只有時間的「7:01 AM」（當地的今天；已過去時是 5 小時用盡、沒有觀測），取該分鐘的第 59 秒。時差（當地減 UTC）取自該 job 的 rollout：檔名 `rollout-<當地時間>-<thread_id>.jsonl` 的時間減第一筆 `session_meta` 的 `payload.timestamp`，取最接近的 15 分鐘倍數，誤差超過 5 秒或不在 UTC-12～UTC+14 為未知；不讀 wrapper 的時區，thread_id 必須恰好一個、rollout 必須恰好一個檔案。時差已知時，重置在現在的 5 小時（多留 60 秒）之後為 `WeeklyQuotaExhausted`，其他為 `FiveHourExhausted`（兩個視窗的文字相同，只能看距離現在多久）；重置晚於現在且在 7 天（多留 60 秒）內時附上該視窗的觀測（已用 100%、`RealJobEvent`），超過 7 天為週用盡但沒有觀測。時差未知時不換算重置時間、沒有觀測：有日期且當成 UTC+14 仍在 5 小時之後必為週用盡，其他為 5 小時用盡；沒有時間或格式不符也是 5 小時用盡、沒有觀測。沒有觀測時 wrapper 的 stderr 寫一行固定文字（不含訊息原文），期限沿用既有的 TTL 規則。觀測只寫失敗模型的列，其他 codex 模型由 `share_subscription_quota` 共用。

所有來源共用 `merge_quota_windows`：

- 週剩餘低於 10%，reset 未到時不因 TTL 恢復。
- 週剩餘至少 10%，過期後轉 unknown。
- 5h 只有耗盡才暫時不可用。
- 缺 reset 時沿用既有期限。
- 舊觀測不得覆蓋新觀測。

現有實作依據：`crates/thala-domain/src/resource.rs:166–266`。

### 9.2 冷卻與登入

冷卻沿用 `WaitingOnly` 與 retry-after。策略排序及改派不得繞過它。現有判定：`resource.rs:122–125`。

登入失效沿用 r1 的持久化修正：

1. 真實 job 回報 `Auth`。
2. 保存失敗訂閱與憑證來源版本。
3. 標為不可用並更新 doctor。
4. 憑證來源更新後，解除對應版本的失敗狀態。
5. 由下一個合法真實 job 驗證執行結果。

目前 harvest 將 Auth 設為一小時有效的 LoggedOut，合併時可因期限到期轉為 Unknown。依據：`harvest.rs:1523–1526`、`crates/thala-domain/src/agent.rs:268–289`。

D6 的恢復應綁定憑證更新。可沿用既有 fingerprint 與重新 discovery 入口，位置是 `crates/thala-daemon/src/schedule.rs:231–287`。

不得新增登入測試 prompt 或付費探測 job。

## 10. 選模紀錄與持久化

### 10.1 原因種類

擴充既有 `FallbackTrace`，保存結構化原因與必要數值。現有型別：`crates/thala-domain/src/resource.rs:101–116`。

| 類別 | 必須可區分的原因 |
|---|---|
| 資格 | 未授權、角色不符、低於最低 tier、tier 未知、adapter 不支援、owner 停用、獨立性不足。 |
| reviewer 保留 | 沒有較高 tier reviewer、reviewer 不可用、reviewer 到守門線。 |
| 額度 | 週額度不足、5h 耗盡、守門線到達、預留造成不足、unknown 放行且未評估數值守門線。 |
| 容量與等待 | 訂閱、全域、worktree 或 provider 滿格，以及限流冷卻。 |
| 排序 | tier 偏好、到期優先、剩餘比例、輪替及穩定同分規則。 |
| 判斷 | 採納、fallback、輸出不在候選集合、等待主 agent。 |
| API | 訂閱優先延後、訂閱均不適用、未授權、profile 無效、預算不足。 |
| 凍結與重選 | 沿用已提交綁定、策略切換、守門線修改、授權到期、準備過期及舊 JobRef 已被取代。 |
| 恢復 | 基礎設施改派、語意或 unknown 鎖定原模型、重試耗盡。 |

候選可有多個原因。CLI 摘要另顯示主要阻擋原因。API 紀錄必須列出各訂閱不適用的原因。

### 10.2 保存位置

沿用 r1 的最小新增：

- 策略版本列：完整內容、digest 與 schema 版本。
- 調度事件列：啟用、到期還原、未啟動重選，以及沒有建立 job 的拒絕或詢問結果。

已建立 job 的凍結資料保留在 `job_selection_traces`。該表以 JobRef 為主鍵並引用既有 job，無法保存未建立 job 的結果。依據：`crates/thala-store/migrations/0005_m4.sql:54–60`。

重複拒絕或詢問紀錄依輸入 digest 與原因去重。新增資料納入 schema、mutation audit 與 witness 驗證。

### 10.3 migration 相依

現行正式 migration 到 6；test-support fixture 固定佔用 7。依據：`crates/thala-store/src/migrate.rs:10–31`。規格已將此列為首次新 migration 的前置，見 `docs/m6-spec.md:618`。

依本輪使用者提供的進度，這項修正已由 Thala claim `dogfood-b1-fixtureschema`、issue #92 處理中。本輪未連線查詢其執行狀態。

因此：

1. 從本設計的拆分建議移除原第 1 張 claim。
2. 第一張新增正式 migration 的 claim 相依於 #92 的有效交付。
3. 整合時核對 fixture 與正式 migration 不撞號。
4. 不在本工作線重做 fixture 修正。

## 11. D7～D10 的交界

### 11.1 D7：沿用詢問，只補缺少宣告

未授權拆分的分支已完成：

- `sizing_needs_answer` 檢查 sizing、child allowance 與回答。
- `Question::SplitPlan` 綁定 plan、revision 與 digest。
- harvest 在回答前阻止採納。
- 同一 plan 回答後可續行；新 revision 需重新回答。

依據：[既有判定](crates/thala-domain/src/plan_review.rs:51)、`plan_review.rs:144–154`、`harvest.rs:1265–1266`、`decision.rs:134–152`。既有測試是 `crates/thala-daemon/tests/m5_r44/plan_review.rs:964–1043` 的 `sizing_without_child_allowance_asks_before_review_or_build`。

**刪除重做這條詢問與阻擋路徑的工作。** 保留既有回答契約，不能在 `next_step.rs` 另加一條不看回答紀錄的阻擋。

新增實作只處理：sizing 過大且已有 child allowance，但 plan 未宣告必要子 claim 的缺口。

1. 在既有 plan review／採納路徑檢查子 claim 宣告與引用。
2. 缺少必要宣告時，不採納為可直接 build 的 plan。之後依原因分兩種處理：
   - workflow 有合法的子 claim 宣告（`workflow.children` 有可用項目），但 plan 漏了引用：交回 planner 修訂 plan，沿用既有 plan 修訂流程。能不能建立子 claim，沿用既有判定（allowance 名單或逐項的 `ChildClaimAuthorized`）；`allowed_children` 是空集合不代表沒有宣告。
   - workflow 沒有可用的子 claim 宣告（`workflow.children` 沒有可用項目）：planner 修訂 plan 也補不出來。沿用既有的主 agent 介入方式（受阻並詢問主 agent），問題中寫明缺少的宣告與授權前置；不要求 planner 自行補出，也不新增宣告註冊或 workflow 改寫機制。
3. 合法宣告後，沿用既有子 claim 建立、預算及輸出契約。

現有 plan 已有 `AcceptanceProducer::ChildClaim` 與 `StageInput::ChildOutput`。依據：`crates/thala-domain/src/plan.rs:64–87`。現有建立流程檢查 `workflow.children` 及 allowance，見 `child_claim.rs:218–256`。本次不得讓 planner 任意改寫 workflow 身分來繞過宣告。

### 11.2 D8、D9：投影與查詢

每日快報從既有 job、usage、ledger 與調度事件投影。回傳查詢截止序號，不增加每日累加計數器。

改派與拆分依持久化紀錄去重。API 花費未知時顯示未知。

表現查詢依 harness＋model 彙整推進率、首次通過 gate 比率與審查發現數。每項比率回傳分子、分母與缺資料數。實作 claim 必須明列計算定義。

既有首次審查彙整可沿用 `crates/thala-store/src/facts/m5.rs:2895–2944`。排序函式不接受表現統計作為輸入。此限制依 `docs/m6-spec.md:345–346、651`。

### 11.3 D10：到期還原與取消入口

暫時授權新增 `expires_at_unix` 與還原目標。到期時：

1. 確認暫時授權仍是最新版本。
2. 仍是最新版本時，新增還原授權版本並記錄來源。
3. 已被後續授權取代時，記錄跳過還原。
4. 未預留與已預留未啟動的工作依 §8 處理。
5. 啟動中與執行中的 attempt 保持凍結綁定。

不得讓自動還原覆蓋 owner 後來的授權。

授權可選填 `expiry`，形狀為 `{"expires_at_unix":1800000000,"restore":{"version":1}}`；子授權的到期時間等於父授權，且 `restore` 為 `"with_parent"`。store 在寫入前檢查帶有 `expiry` 的授權：claim 必須已有授權版本（新送件拒絕，只有 spawn 交易正在寫入的子授權 v1 例外）；`with_parent` 只用於有 spawn 紀錄的子 claim（期限須與父授權相同，由既有的 `authorization_within` 核對）；`version` 的目標版本必須存在、本身沒有 `expiry`，而且內容通過當前量測凍結的檢查；到期時間必須晚於系統時鐘的現在。任一項不符即以 REFUSED 拒絕，不寫入任何列。

每輪處理 claim 前查詢到期授權，並在 immediate 交易內重新確認到期與處理狀態。最新版本仍為到期版本時寫入還原版本，否則只記錄略過事件；重送不寫入。還原會在同一交易中收窄未結案子授權，並為父與各子版本記錄事件，再通知父 claim。事件記錄到期版本、還原來源或父 claim 與父版本，事件授權版本為寫入後生效的版本，時間使用本輪時間。

事件的 reason 固定為 `authorization_expired`，input digest 由固定字串、事件所屬 claim 與其到期版本計算；job、successor、policy digest 與 profile 均為空。

既有取消入口已依下列條件改寫（`cancel_targets`，授權收緊理由）：最新授權要求取消，而且預留時凍結的版本（或其後最近一次明確修訂）或最近的父版本也要求取消時才取消；版本來源由 store 載入的 `authorization_revisions` 提供，清單為空或找不到預留序號時只看最新授權。Core 寫入的版本（到期還原、核准子 claim 時補 allowance、父授權收窄子 claim）不算明確修訂；還原後 owner 寫入與還原版本相同的內容，即為明確撤銷，仍會取消。子授權永不放寬，還原後不再含暫時加入的模型，所以子 claim 另看父 claim 最近的明確修訂，直接修訂子 claim 仍是明確版本，不被父版本抵銷。

還原與啟動的處理依 job 所處階段而不同：
- 已預留、未啟動：有啟用策略時，還原版本的序號晚於預留，既有的 `AuthorizationRevised` 在同一交易重選；沒有策略時，綁定改變走既有的取代再派工，原綁定仍允許就保留。啟動前清除 launch pending 後也回到這個狀態。
- 啟動中（launch pending）：Core 以預留時凍結的版本（`launching_frozen_revision`，與取消判定共用同一份版本取法）重新推導綁定；綁定相同就保留，因此自動還原不會取代啟動中的 job。綁定真的改變（owner 明確修訂、登入失效等）時仍照原規則取代。
- 到期而未還原（Core 停止或還原失敗）：`launch_recheck_for` 在準備任何目錄之前就因最新授權到期而拒絕，`begin_launch` 以系統時鐘再檢查一次作為最後防線；有還原紀錄時 `begin_launch` 另核對模型名單，沒有還原紀錄時不看名單。

處理規則：

- 自動到期還原使模型不再位於最新名單時，已啟動 attempt 仍依凍結授權執行。
- 例外必須核對該 attempt 的凍結版本與到期還原事件，不能只看到「最新事件是到期」就停用全部取消。
- 後續明確收緊或撤銷仍走既有取消條件。
- claim reject、stale attempt 與 timeout 等取消理由維持原流程。

沿用本設計已有的還原事件與版本資料，不另建取消機制。

必要反例：原授權只允許 A，且 `cancel_running_on_tighten=true`；暫時授權加入 B；B 已啟動；到期還原後，B 不得因自動還原被取消。之後若 owner 明確撤銷，仍須依既有條件取消。

新增模型 runbook 依序處理 adapter 支援、能力證據、角色、策略候選與 claim 授權。新增 harness 另須 adapter 與免費訊號測試。

## 12. 測試設計與完成證據

本節的測試名稱是設計時的暫定名稱；實際的測試與逐條對照見 `docs/m6-scheduling-acceptance.md`。

### 12.1 領域與設定測試

新增 `crates/thala-domain/tests/m6_scheduling.rs`，並沿用既有 tier 測試。

| 測試名稱 | 驗收重點 |
|---|---|
| `d1_profile_switch_changes_unreserved_selection` | 未預留工作依新策略選模。 |
| `d1_policy_cannot_expand_adapter_support` | 拼錯或未宣告支援的模型不能由策略啟用。 |
| `d2_selection_and_reservation_share_boundary` | 相同輸入得到相同判定。 |
| `d2_own_reservation_is_counted_once` | 既有預留不再加一次需求。 |
| `d2_guardrail_exact_boundary_is_rejected` | 已知用量到線即拒絕。 |
| `d2_unknown_with_guardrail_remains_available` | 設有 80% 守門線但額度 unknown 時，兩端一致放行數值分支並留紀錄。 |
| `d2_dynamic_slots_preserve_existing_reservations` | 分級跨線只影響新預留。 |
| `d4_expiry_then_rotation_is_replayable` | 到期優先與輪替符合資料。 |
| `d5_subscription_full_uses_free_alternative` | 有合格空格時改派。 |
| `d5_global_full_and_rate_limit_only_wait` | 不以換模型繞過等待。 |
| `d5_semantic_and_unknown_keep_original_model` | 所有入口保持原模型。 |
| `d9_metrics_do_not_change_selection` | 表現資料不影響排序。 |

另驗證：

- 偏好最高的 builder 沒有合法 reviewer 時不能被選。
- reviewer 已到守門線時，不能充當可用保留。
- 低於角色最低 tier 的模型不能被判斷採納。
- API 不先於合格訂閱進入判斷候選。

### 12.2 額度來源與 D7 回歸

D3 四來源分別交付真實 fixture，涵蓋數值、reset、缺欄位、無效值、新舊衝突及過期。

共同反例：

- 週剩餘 5%，TTL 已過但 reset 未到，仍不可用。
- 週剩餘 50%、5h 剩餘 5%，未到守門線時仍可用。
- 無派工時可查數值或明確 unknown。

D7 沿用既有 `sizing_without_child_allowance_asks_before_review_or_build`。新增或擴充：

- `d7_allowance_without_child_declaration_cannot_build`。
- `d7_valid_child_declaration_uses_existing_child_flow`。

既有測試須繼續證明同 plan 回答後不重複阻擋，新 revision 重新詢問。

### 12.3 Ready 對帳與重選

| 測試名稱 | 驗收重點 |
|---|---|
| `d1_pending_ready_restart_keeps_reserved_model_after_rotation` | A 預留後輪替偏向 B，重啟仍沿用 A 的 JobRef、trace 與預留。 |
| `d1_same_model_new_policy_still_reselects` | 模型相同但策略版本變更，仍依規格重選。 |
| `reselection_preview_excludes_only_old_job_reservations` | 16%－新需求 5% 得到 11%，其他 job 預留仍計入。 |
| `reselection_preview_and_transaction_share_candidates` | 交易外判斷與交易內重驗使用相同投影。 |
| `reselection_ask_main_releases_old_without_dispatch` | 詢問時釋放舊預留，不偷用 fallback 或建立新 job。 |
| `reselection_stale_preparation_rolls_back` | facts 過期時保留完整舊狀態，重新準備。 |

### 12.4 崩潰重播

新增 `crates/thala-daemon/tests/m6_scheduling_recovery.rs`。沿用 crash injection，既有切點見 `crates/thala-daemon/src/crash_point.rs:9–30`。

1. **預留提交後崩潰。**  
   保持已提交 JobRef、模型、策略、授權與預留。不得重問判斷或再次推進輪替。

2. **舊預留釋放後、交易提交前崩潰。**  
   回滾後保留完整舊狀態。

3. **重選提交後、通知前崩潰。**  
   只有一個 current 後繼，釋放與連結可查。

4. **詢問結果提交前後崩潰。**  
   舊預留與詢問紀錄保持一致，不重複釋放或派工。

5. **launch pending 後崩潰。**  
   策略切換或暫時授權到期不得釋放該 attempt。

6. **harvest 提交前後崩潰。**  
   usage、預算結算、訂閱釋放與快報一致。

7. **授權到期提交前後崩潰。**  
   還原只發生一次，不覆蓋後續 owner 授權，也不因還原取消合法執行中的 job。

### 12.5 並行競爭與取消

store 測試沿用既有多連線與 `Barrier` 模式，參考 `crates/thala-store/tests/m5_concurrency_queue.rs:9–10`。

| 情境 | 必須成立的結果 |
|---|---|
| 兩張 claim 爭最後一格或額度 | 只提交符合限制的預留。 |
| 策略切換對上舊準備提交 | 不混用策略、授權與判斷輸入。 |
| 重選對上 begin_launch | 只有一方取得資格，不釋放啟動中的預留。 |
| 兩個重選請求處理同一 JobRef | 只建立一個後繼或同一等待結果。 |
| 新預留介入重選預覽 | 舊準備被拒絕並重新推導。 |
| 授權到期對上 owner 新授權 | 不覆蓋新授權。 |
| 同訂閱不同模型競爭 | slot 與額度合計。 |
| 到期還原對上執行中 B | 即使還原授權有 `cancel_running_on_tighten=true`，B 仍保持凍結。 |
| 到期後 owner 明確撤銷 | 既有取消條件仍生效。 |

### 12.6 D1～D10 完成證據

| 需求 | 主要證據 |
|---|---|
| D1 | 三策略解析、切換歷史、Ready 凍結對帳與同模型版本變更。 |
| D2 | 共用計算、unknown、去重、並行分級及競爭。 |
| D3 | 四來源 fixture、有效期反例及無派工查詢。 |
| D4 | 到期排序、輪替及提交後重啟。 |
| D5 | agy 真實輸出、滿格改派、語意反例及重試上限。 |
| D6 | 冷卻、Auth 持久化、憑證更新與無付費探測。 |
| D7 | 既有未授權詢問回歸，以及有 allowance 的宣告檢查。 |
| D8 | 快報與原始紀錄對帳。 |
| D9 | 統計定義、缺值及排序不變。 |
| D10 | 到期還原、取消例外、明確撤銷回歸及 runbook。 |

WP-B-INT 使用同一張 claim 串起選模、預留、啟動、收取與快報，途中遇到守門線、額度用盡改派及策略切換。驗證選中模型等於實際模型，預留沒有重複或提早釋放。需求依據：`docs/m6-spec.md:360`。

實作完成後使用既有 `scripts/gates.sh` 與 repo 必要檢查，不另建驗證入口。現有 gates 見 `scripts/gates.sh:51–63`，policy 設定見 `.project-policy.yml:25–55`。本輪未執行。

## 13. 實作與設計的差異（2026-12-24）

以下是現行行為，與前文不同時以本節為準。除第 8 點外都是主 agent 的補記，不是 owner 裁決。

1. **詢問**（§8.5、§10、§12.3、§12.4 第 4 點、第 6 張第 3 點、第 8b 張第 2 點）：選模有確定性規則（`judgment.rs` 的 `has_deterministic_rule`），`promote` 對它不會回 `AskMainAgent`，所以沒有程式會寫 `SelectionAsked`。有啟用策略而要重選時，沒有可派的後繼就在同一交易釋放舊預留並記錄 `SelectionWaiting`。
2. **限流**（§7.1、§7.3、§9.2、§12.1、第 7 張第 2 點）：claude、codex、copilot 冷卻時，有其他合格候選就改選，沒有才等待；重做被退回的 candidate 時例外（§7.3）。agy 的限流只記在回報的那個模型：它排在最前時等待，排在後面時只排除它，其他 agy 模型照常可派。
3. **冷卻時已預留的 job**（§8.2、§8.3）：Core 把冷卻中的 provider 當成 5 小時視窗耗盡來推導（`core_loop.rs` 的 `derive_core_step_for_tick_once`）。有其他合格候選時，已預留的 job 會被取代，啟動中的也會，但該 stage 等它的程序確認結束才再派。沒有其他候選時，有策略就保留，沒有策略就釋放並等待。M7 更新：啟用策略時，因冷卻改選的紀錄寫成 `RateLimited`，文字另列冷卻期限。若原本的 5 小時額度已經耗盡，仍寫成 `FiveHourExhausted`。
4. **同交易重選**（§8.2、§8.5）：只在有啟用策略，而且預留後又啟用策略（含切換）、修訂授權或到期還原時成立。沒有策略，或因其他原因（例如額度用盡、provider 冷卻）被取代時，是取代、再派工兩筆交易，中間中止時由下一個 tick 派工。
5. **交易內重驗**（§8.4 第 3 點、§8.5 第 4、5 步、第 8b 張第 1 點）：核對策略與授權序號、額度、格數與預算，不重算候選。序號不符就不寫入，由 Core 重新推導；沒有啟用策略時不核對序號。交易外的投影不扣回舊 job 的 pi API 預留，預算因此不足而沒有其他候選時，先釋放並等待，下一個 tick 再派。
6. **保存的內容**（§3.3、§8.1、§10.1）：選模紀錄有策略的 revision、digest、profile、啟用序號，以及各候選的原因與排序；沒有授權版本、adapter 宣告、額度觀測序號與命中的並行規則。要不要重選以 store 序號比較。`ConcurrencyRuleMatched`、`GlobalCapacityFull`、`WorktreeCapacityFull` 沒有程式會寫入。重選的原因記在 `reselected`、`selection_waiting` 事件，不在後繼 job 的選模紀錄。
7. **改派排除的模型**（§7.3）：排除最近一次造成改派的失敗模型；沒有其他授權模型能接該 stage 時才不排除，判斷時不看其他模型目前的額度。所以有策略時，兩個模型先後額度用盡，最近失敗的那個先恢復也要等另一個；沒有策略時會選回它。`ModelMismatch` 沒有 adapter 會產生（`docs/m3-spec.md` 的 Q-28）。
8. **策略數字**（「需要 owner 裁決的事」第 1 項）：owner 已於 2026-12-07 核定，範圍見 `docs/scheduling-policy.md`。

## 拆成 claim 的建議

保留 r1 的編號方便追溯；原第 1 張已移除。第 8 張依 B1、B3 分成對帳與交易兩個契約。

下列檔案均相對於 repo 根目錄。每張 claim 約 2～5 個主要實作與測試檔，另依政策補 changelog。共同型別、schema 及同一入口的修改依序交付。

**相依關係：**

- 首次正式 migration 相依於既有 `dogfood-b1-fixtureschema`／#92 的有效交付。
- 第 2 張先提供共用型別；第 3、4 張完成設定與判定。
- 第 5 張提供保存契約；第 6～8 張接入選模、對帳與交易。
- 第 14 張沿用第 5、8 張的版本與事件資料。
- 第 17 張在各需求交付後完成 WP-B-INT。

### 2. 策略與角色資料契約

**目標：** 定義策略、角色下限及候選資料。

**檔案：** 新增 `crates/thala-domain/src/scheduling.rs`、`src/lib.rs`、`config/scheduling.json`、`tests/m6_scheduling.rs`；`src/lib.rs` 與測試位於 domain crate。

**驗收：**

1. 三個 profile 可解析並確定性計算 digest。
2. 非法值、重複項及缺證據被拒絕。
3. 未核定資料不作正式環境預設。

### 3. 模型候選與設定接線

**目標：** 資料化策略候選與 tier，保留獨立的 adapter 支援宣告。

**檔案：** `docker/generate-default-config.py`、`crates/thala-daemon/src/config.rs`、`src/agents/mod.rs`、對應設定測試。

**驗收：**

1. 策略不覆寫 harness `models` 或藉此啟用 adapter。
2. 未宣告支援的模型不能進入策略候選。
3. 歷史 M5 凍結名單仍可讀。

### 4. 共用額度與容量判定

**目標：** 消除選模與預留落差。

**檔案：** domain 的 `resource.rs`、`scheduling.rs`、store 的 `write.rs`，以及兩層測試檔。

**驗收：**

1. 相同輸入得到相同結果。
2. 同訂閱及自己的需求只計一次。
3. 已知守門線等號拒絕，unknown 明確沿用可用分支。
4. 並行分級只影響新預留。

### 5. 策略版本與事件保存

**目標：** 保存可重播版本與沒有建立 job 的結果。

**檔案：** 新 migration、`crates/thala-store/src/migrate.rs`、`schema.rs`、調度讀寫模組及測試。

**驗收：**

1. 核對 #92 交付後，正式 migration 不與 fixture 撞號。
2. 版本不可覆寫，事件重送不重複。
3. 新資料納入 audit 與 witness。
4. 舊 trace 與升級路徑相容。

### 6. 固定選模順序與原因

**目標：** 落實 §4.2 前四步。

**檔案：** domain 的 `next_step.rs`、`scheduling.rs`、`resource.rs`，daemon 的 `core_loop.rs` 及領域測試。

**驗收：**

1. 資格、reviewer 保留、排序與判斷依序執行。
2. API 不先於合格訂閱進入判斷。
3. 保留既有 `AskMainAgent`，各排除及排序結果可解釋。

### 7. 派工拒絕分類與滿格改派

**目標：** 區分等待與改派。

**檔案：** store 的 `write.rs`、daemon 的 `core_loop.rs`、domain 的 `next_step.rs`，以及 store、daemon 測試。

**驗收：**

1. 單訂閱滿格時改派到有空格的合格訂閱。
2. 全域滿格與限流維持等待。
3. 提交前競爭不建立假失敗 job。

### 8a. Ready 凍結與對帳

**目標：** 修改既有 `reconcile_pending_ready`，避免重播重新輪替。

**檔案：** domain 的 `job.rs`、store 的 `facts.rs`、daemon 的 `core_loop.rs`，以及領域、daemon 測試。

**驗收：**

1. 無重選理由時沿用 JobRef、binding 與 trace。
2. A 預留後重啟，即使輪替偏向 B 也不取代 A。
3. 同模型但策略或授權版本變更仍進入重選。
4. 保留既有 stage/input 失效與 launch hold 行為。

### 8b. 釋放投影與原子重選

**目標：** 完成交易外判斷、交易內重驗及啟動競爭。

**檔案：** store 的 `facts.rs`、`write.rs`，daemon 的 `core_loop.rs`、`launch.rs` 及整合測試。

**驗收：**

1. 預覽只排除指定舊 JobRef 的資源，與交易內候選一致。
2. 有結果時同交易釋放與預留；Ask 時同交易釋放並記錄詢問。
3. 輸入過期或寫入失敗完整回滾。
4. 不釋放 launch pending，重送不產生第二個後繼。

### 9. 跨模型重試上限

**目標：** 改派不能繞過授權上限。

**檔案：** domain 的 `job.rs`、`next_step.rs`、領域測試及 `docs/m6-spec.md`。

**驗收：**

1. 依 owner 核定範圍累計真實失敗。
2. 語意與 unknown 保持原模型。
3. 未啟動重選不增加失敗計數。

### 10. claude 與 codex 額度回歸，各一張

**目標：** 驗證既有來源符合 D3。

**檔案：** `crates/thala-daemon/src/harvest.rs`、各來源 fixture 與測試。

**驗收：**

1. 真實 fixture 可解析數值與 reset。
2. 缺值維持 unknown。
3. D3 有效期反例通過。

### 11. agy 與 copilot 免費額度來源，各一張

**目標：** 交付已查證的免費來源。

**檔案：** daemon 的 `discovery.rs`、`agents/mod.rs`、對應 harness JSON、fixture 及來源測試。

**驗收：**

1. 附免費性與真實輸出依據。
2. 無效輸入不產生假數值。
3. 無派工時可查數值或 unknown。
4. 不新增付費探測。

### 12. 冷卻與登入恢復

**目標：** 完成 D6。

**檔案：** domain 的 `agent.rs`，daemon 的 `harvest.rs`、`schedule.rs`、`discovery.rs` 及測試。

**驗收：**

1. 冷卻期間不派該訂閱。
2. Auth 不因固定期限自行恢復。
3. 憑證更新解除對應失敗狀態。
4. 登入失效只由真實 job 提供證據。

### 13. 有 allowance 的 sizing 宣告檢查

**目標：** 補有 allowance 卻缺少必要子 claim 宣告的採納缺口。

**檔案：** domain 的 `plan_review.rs`、`plan.rs`，daemon 的 `harvest.rs`、既有 `tests/m5_r44/plan_review.rs`；若需補子流程反例，再使用 `child_claim.rs`。

**驗收：**

1. sizing 過大但缺必要宣告時，不能直接進 build。
2. 合法宣告沿用既有子 claim 流程。
3. 反例：有 allowance，但 workflow 沒有可用的子 claim 宣告時，claim 受阻並詢問主 agent，不會反覆交回 planner 修訂。
4. 回歸：workflow 有宣告、`allowed_children` 是空集合、plan 漏引用時，交回 planner 修訂；之後經逐項核准可以建立子 claim（沿用 `m5_wp16_child_claims.rs` 的既有情境）。
5. 既有未授權詢問測試與回答後續行為維持通過。
6. 不另建忽略 plan digest 回答的 sizing 阻擋。

### 14. 暫時授權到期與取消判定

**目標：** 到期還原遵守凍結，同時保留明確撤銷。

**檔案：** domain 的 `authorization.rs`、`agent.rs`，store 的授權寫入模組，daemon 的 `core_loop.rs` 及整合測試。

**驗收：**

1. 到期還原冪等且不覆蓋後續授權。
2. 各狀態依 §8 處理。
3. 自動還原不觸發既有 attempt 的 `AuthorizationTightened` 取消。
4. 明確收緊、reject 與 stale 等取消行為維持。

### 15. 快報與表現查詢，各一張

**目標：** 交付 D8、D9。

**檔案：** domain 的 `projection.rs`、store 投影模組、monitor 查詢、CLI 及投影測試。

**驗收：**

1. 快報與原始紀錄對帳。
2. 比率附分子、分母及缺資料數。
3. 表現資料不改變排序。

### 16. 策略操作與新增模型 runbook

**目標：** 提供驗證、切換與查詢入口。

**檔案：** CLI 入口、調度 CLI 模組、控制介面、操作測試及 runbook。

**驗收：**

1. 無效輸入不取代有效版本。
2. 切換歷史可查。
3. 新增模型先處理 adapter 支援，再提供能力、策略與授權。
4. monitor 不能切換策略。

### 17. 崩潰重播與 WP-B-INT

**目標：** 完成 §12 的競爭與端到端驗收。

**檔案：** `crates/thala-daemon/src/crash_point.rs`、recovery 測試、store 競爭測試、端到端測試及驗收紀錄。

**驗收：**

1. 崩潰重播後 binding、輪替、預留與結算一致。
2. 最後一格、最後額度與啟動競爭不超配或提早釋放。
3. 同一 claim 經過守門線、改派及策略切換。
4. 選模紀錄、實際模型與快報一致。

## 需要 owner 裁決的事

1. **正式策略的角色下限與排序資料。**  
   保留 r1 的起始建議：planner Tier1、builder Tier1、reviewer Tier2。三個 profile 的偏好、守門線與動態格數仍須核定，不能視為現行正式設定。

2. **D2 是否接受 M4 的保守觀測重疊。**  
   本設計消除預留重複列入，但保留觀測已含部分消耗時的保守扣除。若 D2 禁止這種重疊，需要可對帳的用量資料。

3. **D5 的總重試上限是否跨 stage。**  
   保留 r1 建議：維持每 stage 契約，納入該 stage 可改派的真實失敗。若改為 claim 全 stage 共用總額，須明確取代 M1 定義。

## 審查處置（第 1 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| B1 | 採納 | §4、§6、§8.3、§12.3～12.4、claim 8a | 現行對帳重新推導模型且未比較策略與授權版本，必須先判斷凍結才能正確重播。 |
| B2 | 採納 | §11.3、§12.5、claim 14 | 最新授權會觸發既有取消，因此到期還原必須在取消入口辨別凍結例外。 |
| B3 | 採納 | §5.3、§8.4～8.5、§12.3、claim 8b | 交易外與交易內須使用同一釋放投影，並明訂 Ask 時釋放舊預留後等待。 |
| B4 | 採納 | §3.3、§5.2、§10.1、§12.1、claim 4 | 程式與計畫均將 unknown 視為可用，不能讓數值守門線增加隱含阻擋。 |
| B5 | 採納 | §3.2～3.4、§12.1、claim 3、16 | discovery 只複製宣告名單，因此策略不得生成自己的支援驗證依據。 |
| B6 | 採納 | §2、§11.1、§12.2、claim 13 | 未授權詢問與 digest 回答已實作，新增工作只補有 allowance 的宣告缺口。 |
| 刪減 1 | 採納 | §11.1、claim 13 | 刪除重做未授權拆分詢問的工作，沿用既有程式與測試。 |
| 刪減 2 | 採納 | §3.2、claim 3 | 刪除策略候選覆寫 adapter 支援名單的步驟。 |
| 刪減 3 | 採納 | §10.3、拆分相依關係 | 原第 1 張移出拆分建議，依本輪指示改相依既有 `dogfood-b1-fixtureschema`／#92。 |

## 審查處置（第 2 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| B7 | 採納 | §11.1、claim 13 | 分清「plan 漏引用」與「workflow 沒有可用宣告」兩種情況；後者交主 agent，不讓 planner 反覆修訂。 |
| 刪減（§6） | 採納 | §6 | 改為引用 §8.3，規則只寫在一處。 |

## 審查處置（第 3 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| B8 | 採納 | §11.1、claim 13 | 只以 `workflow.children` 判斷有沒有宣告；建立資格沿用既有的 allowance 或逐項核准，並補空名單的回歸。 |

## owner 裁決（2026-12-05）

原話在編排目錄的裁決紀錄。

1. 角色下限：owner 回答「Plner應該是tier3吧?Reviewer高builder一階沒問題。」本設計據此定 `role_min_tier`：planner tier3、builder tier1；reviewer 維持「嚴格高於 builder」的既有規則（builder 是 tier1 時 reviewer 至少 tier2）。三個 profile 的偏好、守門線與動態格數，在實作策略資料時由主 agent 提出一組數字請 owner 核定。
2. D2：接受保守扣除。
3. D5：重試上限維持每個 stage 各自計算。

