# WP16 §11.2 第 8 點裁決前分析：非 SatisfyUntilDone 子 claim 的結案

- 分析基準：`74664095ae8f9c254309eac71d283c5e07b6e80e`（`wt/m5-core/m5-workflow-samples-children` 的 HEAD，detached）。
- 輸入：報告分支 `m5-cloud-report/m5-workflow-samples-children-r12`（`1344b1b`）的 `cloud-report.md` 與 `crates/thala-daemon/tests/m5_wp16/workflow_samples_tests.rs`（F-WF5 前半）。
- 方法：唯讀靜態閱讀，行號都以本基準 grep 核對。本輪**沒有**重跑 cargo；實測行為沿用上一輪 builder 的停工輸出。
- 下文「行號」都是 repo 相對路徑。`next_step.rs` 指 `crates/thala-domain/src/next_step.rs`，`write.rs` 指 `crates/thala-store/src/write.rs`，`m5.rs(write)` 指 `crates/thala-store/src/write/m5.rs`，`facts.rs(store)` 指 `crates/thala-store/src/facts.rs`，`facts/m5.rs` 指 `crates/thala-store/src/facts/m5.rs`。

## 0. 結論摘要

1. **父 claim 的 `AcceptanceProducer::ChildClaim(name)` 驗收標準，滿足與否和子 claim 是否結案無關，也和子產出無關。** 判定方式與一般 MachineGate／Review 驗收標準相同，只看父自己 current candidate（或 ship candidate）上的 evidence。ChildClaim 對應只在驗收標準**未滿足**時決定要排什麼 producer。這個 producer 要求子 claim 已結案（`closure.is_some()`）才會派 integrator。父 claim 自己的 done 推導**完全不檢查**子 claim。
2. **hold 只在子樹全部結案、且子樹所有 reservation 最後一筆都是 Release 之後**，才由 Core 檢查點結算。結案種類（done 或 reject）都可以。子 claim 永遠不結案時：
   - hold 永不結算，而且沒有任何 doctor 告警；
   - 父 claim 拿不到子產出，無法 done；
   - 子 claim 卡在同 target 的 merge queue 首位，**連帶擋住同一 target（trial branch）上所有 claim 的 merge**，包括 cohort 的 development claim；
   - 子 claim 持續要求主 agent 回答 `RejectOrAdjustAuthorization(FormShipCandidate)`。store 層並不擋「放寬子授權」這種答覆，是 fail-open 路徑。
3. **選項評估**：
   - (a) 新增 Closure 變體：與計畫 §7.4 的「結案只有 done／reject」（Paul 已確認）、M1 的「`Closure` 恰兩變體」、0001 的 CHECK、§13.5 的凍結範圍全部衝突，**不建議**。
   - (c) 不需 merge 的 DoneRecord：現有型別做不到（三欄必填、`deny_unknown_fields`）。
   - 可行的是 (b)＋(c′)：子 claim 不自行 ship，驗收標準全滿足後**等待父整合**；父 claim 以 `ChildOutput` 整合，並在 ship 前確認每個子產出都在自己 candidate 的 lineage 內；父 done 的**同一結案交易**以**父的 ship candidate／merge 紀錄**寫子 claim 的 `Closure::Done(DoneRecord)`。這是既有「父 reject 級聯」的對稱版。
   - (c′) 不新增 Closure、不動 DDL、不放寬子授權，但需要編排者追補一小組契約：兩個 `ClaimFacts` additive 欄位，以及「等待父整合」的 `Producer`／`AuthorizedProducer`／`WaitingCondition` 變體各一。
4. **F-WF5 轉綠的獨立前提**：上一輪 spec_gap 3（integrator 一次只能帶一個子產出）與 gap 4（`CandidateOrigin::ChildOutput` 無 production 產生路徑）。不論結案方案怎麼選，N≥2 的整合都推不出合法 job，需要另行裁決（見 §4.3）。

---

## 1. 父 claim 的 ChildClaim 驗收標準如何判定，父的 close 推導是否要求子 claim 結案

### 1.1 驗收標準的滿足判定：不看子 claim

- `evaluate_criteria_with_diagnostics`（`next_step.rs:2874`）只依 `criterion.verification` 分流：
  - GitSnapshot 走 snapshot。
  - MachineGate／Review（`:2939`）一律取 `criterion_subject`（`:2821`～`:2840`）：integration 驗收標準取 active／completed ship，其他取 `reconciled.current_source`，也就是**父自己的** current candidate。
  - 之後以 gate pin／reviewer 獨立性比對 evidence（`:3038` 起）。
  - 整段沒有 `AcceptanceProducer::ChildClaim` 分支。plan mapping 只在 `is_integration_criterion`（`:5878`）裡用來判斷是不是 integration 驗收標準。
- production 的 gate evidence 的 `criteria` 欄位，是 spec 中**所有** `MachineGate{gate}` 與該 gate 同 id 的驗收標準，不看 mapping（`crates/thala-daemon/src/harvest.rs:1392`～`:1407`）。
  - 以 F-WF5 的資料為例：父的 unit gate 只要在父 candidate 上跑一次，就同時滿足 `AC-1`、`AC-p1`、`AC-p2`。
  - **結論：「AC-pN 已滿足」不代表 pN 的產出已被整合。** 這是現有語意洞，見 §5.3。
- 判定結果與子 claim 的 closure 無關。`ReconcileSummary.children_terminal`（`next_step.rs:2557`～`:2562`，`closure.and(terminal_candidate)`）只進 trace，推導決策沒有讀它。

### 1.2 ChildClaim 對應如何影響 producer：只在未滿足時，且要求子已結案

- 驗收標準迴圈遇到 `Satisfied` 就 `continue`（`next_step.rs:4171`）。只有未滿足、而且不是 integration 的驗收標準，才會呼叫 `producers_for_criterion`（`:4270`）。ChildClaim 的對應分支是 `:6530`～`:6532`，它會呼叫 `m5_child_claim_producers_hook`（`:6107`～`:6191`）。
- hook 的行為：
  - 子 claim 已有 spawn 列且 closure 為 Reject → `ResolveBlocked(ChildClaim{ChildNotDone})`（`:6120`～`:6124`；§11.2 第 6 點）。
  - 沒有 spawn 列但父授權有 M5 欄位 → `SpawnRecordMissing`（`:6125`～`:6132`）。
  - **子 claim 未結案 → `WaitChildren([child])`**（`:6142`～`:6144`）。
  - 子 claim 已結案（Done；舊式無 spawn 列者連 Reject 也算）→ integrator stage，輸入 `StageInput::ChildOutput(name)`（`:6145`～`:6157`）。
  - 子 claim 不存在 → `CreateChild` 或 `ApproveChildClaim`（`:6187`／`:6189`）。
- integrator 的 input manifest 取 `child.terminal_candidate`（`:6895`～`:6899`），也就是子 claim 最新一個已採信的 candidate（`facts.rs(store):2522`～`:2525`），**本身不看 closure**。卡住 integrator 的是上面那個 hook 的 closure 判定。
- **要求 Done 嗎？** 對 Core 建立（有 spawn 列）的子 claim：要派 integrator，子 claim 必須已結案而且不是 Reject，實質上就是要 `Closure::Done`。現行程式裡，這個 Done 只能來自子 claim 自己的 merge（§2.3）。

### 1.3 父 claim 自己的 close：不要求子 claim 已結案

- done 的唯一產生點是 `MergeReconciliation::Done | ReceiptMissingRecovered` 分支（`next_step.rs:3931`～`:4003`）：
  1. 檢查 `criteria_all_satisfied`（`:3942`；`:5791`）；
  2. 檢查 `ship_eligibility` 與 closing operation；
  3. 通過才 `Producer::Close(DoneRecord{…})`（`:3988`）。
  - 整段沒有任何子 claim 條件。之後 `Derivation::Close(Closure::Done)`（`:5478`～`:5480`）只多等 candidate ref。
- store 的 `close_claim_tx`（`write.rs:7972`）：
  - Done 分支只取消自己的 job（`:8042`～`:8043`）。
  - **只有 Reject 會級聯子 claim**（`:8053`～`:8056` → `m5.rs(write):1691` `cascade_parent_reject_tx`）。
  - **父 done 時，未結案的子 claim 會原樣留下**。
- DDL 只在子 claim INSERT 時要求父未結案（`crates/thala-store/migrations/0006_m5.sql:129`～`:133`），沒有結案時的守衛。
- 所以父 claim「等子 claim」只有一種途徑：某個 ChildClaim 驗收標準仍未滿足，hook 推出 WaitChildren。依 §1.1，一旦父的 gate evidence 把該驗收標準標成滿足，父 claim 就能不等子 claim 直接 ship／done。

---

## 2. hold 的結算時點，以及子 claim 永遠不結案的後果

### 2.1 hold 的生命週期

| 時點 | 行為 | 位置 |
|---|---|---|
| 子 claim 建立 | spawn 交易在父的 claim-scope budget 寫 `Hold`（`reservation_id="hold:<child>"`）；子 budget＝`budget_units_per_child` | `m5.rs(write):1271`、`:1394`～`:1395`；觸發器 `0006_m5.sql:656`～`:667` |
| 子 claim 的 job | 子 budget 照既有 Estimate→…→Settle→Release 流程 | §11.2 第 3 點 |
| 子 claim 結案 | **不做任何預留轉換**；`close_claim_tx` 沒有 hold 邏輯 | `write.rs:7972`～`:8065`；§11.2 第 3 點 |
| 父 claim reject | 級聯 reject 子 claim，**不動 hold** | §11.2 第 6 點；`m5.rs(write):1691`～`:1733` |
| Core 檢查點（每輪迴圈開頭） | `m5_hold_checkpoint` → `settle_holds` → `settle_child_hold` | `crates/thala-daemon/src/core_loop.rs:151`、`:950`～`:952`、`:9776`～`:9797`；`m5.rs(write):1539`～`:1599` |
| 結算條件 | hold 存在且未結算；**子樹全部 `closure_kind IS NOT NULL`**（done 或 reject 都可以）；子樹所有 reservation 最後一筆是 Release；settle ≤ held | `crates/thala-domain/src/budget.rs:533`～`:600`（`SubtreeOpen` `:558`～`:562`、`SubtreeReservationOpen` `:579`～`:586`）；`facts/m5.rs:1331`～`:1348`；SQL 再驗 `0006_m5.sql:669`～`:677` |
| 結算結果 | `HoldSettle`＝子樹 Settle 合計、`HoldRelease`＝held−settle；之後子 budget 封存 | `m5.rs(write):1561`～`:1589`；`0006_m5.sql:684`～`:687` |

結算依據是「**子樹是否已結案**」，不是「是否 Done」。釋放只有 `HoldRelease` 一條路，而 `HoldRelease` 必須在 `HoldSettle` 之後。既有測試 `m5_chd7_child_hold_settles_after_subtree_final`（`crates/thala-daemon/tests/m5_wp16/core_loop_tests.rs:1463`）也是在測試內用捏造的 `DoneRecord` 直接 `close_claim` 子 claim 來驗結算；production 沒有這條路徑。

### 2.2 子 claim 永遠不結案的後果

1. **hold 永不結算，而且沒有告警。**
   - 結算永遠得到 `SubtreeOpen`。
   - 父的 `balance().remaining` 長期少 held（`budget.rs:373`），`total_budget_units` 的已配額也一直被佔用（影響之後的 spawn 判定）。
   - doctor 的 `ChildHoldPending` 只對**已結案**、而且結案超過 3600 秒仍未結算的 hold 發出（`facts/m5.rs:1805`～`:1820`）。從未結案的子 claim **完全沒有告警**。
2. **父 claim 無法 done。**
   - 父的 AC-pN 尚未滿足時，hook 會一直推 `WaitChildren`（`next_step.rs:6142`～`:6144`），integrator 永遠不會被派出。
   - 就算父 claim 拿到了 candidate，下一點的 merge queue 也會擋住它。
3. **merge queue 死鎖，影響範圍超出這個父子樹。**
   - 子 claim 的驗收標準全滿足後，走父 claim 同一條 ship 路徑：`EnqueueMergeQueue`（`next_step.rs:4327`～`:4328`）→ 排程時送出 `ClaimReady`（`:5450`～`:5457`）→ 輪到首位時推出 `form_ship_producer`（`:4388`～`:4389`）。
   - 子授權不含 FormShipCandidate，於是得到 `Ask(RejectOrAdjustAuthorization(FormShipCandidate))`（`:5117`～`:5127`）。
   - 這條路徑**不會送出 `ClaimNotReady`**，子 claim 就一直留在 queue 首位。上一輪實測：p1 在首位發問、p2 `Waiting(MergeQueueTurn)`。
   - merge queue 以 (repo, target_branch) 為鍵（`crates/thala-store/src/merge_queue.rs:111`），子 claim 一定和父同一 target（`0006_m5.sql:129`～`:133`）。coverage lane 的 target 是 trial branch，與 cohort claim 相同（`crates/thala-daemon/src/cli_m5/ops.rs:359` 的 CASE）。
   - **因此卡住的子 claim 會擋住 trial branch 上所有 claim 的 merge**，包括 cohort 的 development claim，會影響量測。
4. **子 claim 持續發問，並且邀請違規的答覆。**
   - 主 agent 唯一合規的答覆是 reject，結果是父 claim 被 `Blocked(ChildNotDone)`。
   - 另一個答覆「調整授權」在 store 層**不會被擋**：CLI `revise_authorization`（`crates/thala-daemon/src/cli.rs:749`～`:784`）→ `insert_authorization_version_tx`（`write.rs:2039`～`:2058`），只做 `validate`，不檢查 `authorization_within(子, 父)`。`authorization_within` 只在 spawn 時檢查（`m5.rs(write):1331`），§11.2 第 5a 點的收窄也只在父授權變更時執行。
   - 所以 §11.2 第 5a 點聲稱的「任何時刻 `authorization_within(子最新, 父最新)` 成立」，碰到直接修改子授權時並不成立（fail-open）。
5. **其他影響。**
   - 子 claim 的 worktree、分支在結案前不清（計畫 L1691），candidate ref 的保留期也不起算。
   - 子 claim 一直算「開放中的 lane claim」：ops 稽核的 `active_claim_exists_at`（`cli_m5/ops.rs:344`～`:359`）會一直判定有開放中的 claim。
   - F-WF5 的「子樹終態後兩筆 hold 結算」不可能成立。

### 2.3 規格措詞與程式的偏差（建議記入 §14.6）

§11.2 第 8 點寫的是「子授權缺 Merge 會以既有 `AuthorizationInsufficient` 阻擋」。實際程式只有 `Resync` 會走 `removed`＋`AuthorizationInsufficient`（`next_step.rs:5119`～`:5121`）；其他缺少的 git 操作（含 FormShipCandidate、Merge）都會變成 `Ask(RejectOrAdjustAuthorization(kind))`（`:5122`～`:5126`）。所以實際行為是**向主 agent 發問**，不是 Blocked。

---

## 3. 設計選項

共同約束（這些是判準，不是選項）：

- 計畫 §7.4（`docs/refactor-plan-v0.3.10.txt:701`～`:705`）規定結案只有 done／reject，而 done 要求「git merge 成功且實際結果與受測結果一致」。同一立場也見 `:521`、`:1662`（「不得回頭把原claim改成第三種結案狀態」）、`:2421`、`:2548`（R25/R26）、`:2634`（Paul 已確認）。
- 計畫 §5.4（`:565`）：「巢狀：需要子 workflow時建立 child claim，parent只依賴child terminal artifact/evidence」。
- M1 規格：V8「done 只看 `MergeReconciliation::{Done, ReceiptMissingRecovered}`」（`docs/m1-spec.md:688`）；「`Closure` 恰兩變體」（`:690`）。
- m5-spec：§11.2 第 3 點（子授權不含 ship 類操作、「由父 claim 整合後才 ship」）；§1.3（不新增 `BlockedReason`／`DecisionKind` 變體，`Producer` 只加 `CreateChild`，0006 不 ALTER／重建）；§13.5（未列出的既有檔維持凍結，`migrations/0001～0005` 明確不改）；§4.0 第 7 點（契約不足即停工）。

### (a) 新增 Closure 變體（例：子產出被父採用即結案）

- **改哪些檔**：
  - `crates/thala-domain/src/closure.rs`（不在 §13.5，屬凍結檔）；
  - 所有對 Closure 做 match 的位置：`write.rs:1616`～`:1617`、`:1765`～`:1770`、`:7979`～`:7982`、`:7997`～`:8001`、`:8034`～`:8045`；
  - store loader：`facts.rs(store):184`～`:191` 把非 reject 的 JSON 當 Closure 解碼；`:2526`～`:2541` 遇到未知 kind 會回 `InvalidData`；
  - cohort outcome 對照（`facts/m5.rs:1451`～`:1456`）、`measurement.rs:398`、`launch.rs:385`、`agent.rs:1013`、`projection.rs:141`／`:308`、`core_loop.rs:9848`、`next_step.rs:6120`；
  - `naming.rs:159`（「done／reject」→`Closure`）。
- **新 pub 型別／DDL**：需要。
  - 新變體與其紀錄型別（名稱要通過 naming lint，並在 m5-spec §4 宣告）。
  - `claims.closure_kind` 的 `CHECK (closure_kind IN ('done','reject'))`（`migrations/0001_init.sql:38`）只能靠重建表才能改。這違反 §1.3「0006 不 ALTER、不 DROP、不重建」與 §13.5「0001～0005 明確不改」。
  - 若改把新變體偷存在 `closure_kind='done'` 底下，就是對 SQL 消費者說謊：`claim_spec_inputs` 觸發器（`0006_m5.sql:143`～`:146`）、`installer/target.rs:338`、cohort 的 Merged 判定都會誤判。存在 `'reject'` 底下則會撞上 `$.reason` 的 CHECK（`0001_init.sql:43`）。
- **對第 6 點與 hold**：hold 只看 `closure_kind IS NOT NULL`，DDL 若能改則不受影響；第 6 點不受影響。
- **M1～M4 測試衝擊**：
  - `closure.rs:28` 的 `s7_4_closure_two_variants` 及其背後的 M1 規格條文；
  - migration／schema 測試對 0001 的 CHECK 與觸發器的斷言（F-MIG 系列）；
  - 所有窮舉 match 都會編譯失敗。
- **風險**：直接違反計畫正文與 owner 已確認的結論，需要 MAJOR 層級的計畫修訂。**不建議。**

### (b) 子 claim 不自行結案，父 claim 以「子 claim 驗收標準全滿足＋已採信 terminal candidate」取用，父 done 時同交易收尾子 claim

拆成兩半：前段是「子 claim 等待」與「父 claim 取用」，後段是「收尾用什麼紀錄」。

**前段（b-core，不論後段怎麼選都需要）**

1. **子 claim 端**：Core 建立的子 claim 在驗收標準全滿足後，不走 ship 路徑，改為「等待父整合」。
   - 插在 `next_step.rs:4327`（`EnqueueMergeQueue`）之前。
   - 若子 claim 已在 queue 中（升級前遺留，或其他競態），送出 `ClaimNotReady` 離開 queue。
   - 要辨識「本 claim 是 Core 建立的子 claim」，現有 facts 不夠：`ClaimFacts.child_spawns` 是**本 claim 的子 claim**清單（`crates/thala-domain/src/facts.rs:79`～`:81`）。需要 additive 欄位，例如 `ClaimFacts.spawn_record: Option<ChildClaimSpawnRecord>`，由 store 以 `child_claim_spawns WHERE child_claim_id=?` 讀出。
   - 不建議改用「有 parent 且授權缺 FormShipCandidate」的推斷：M1～M4 的舊子 claim（無 spawn 列）會被誤判。
2. **「等待父整合」需要非空的下一步**：計畫 L729 的完整性 property 要求可達、未結案的 claim 一定要有下一步。
   - 現有 `WaitingCondition` 沒有語意相符的變體：`ChildClaims` 的畫面文字是「等待子 claim 完成」（`crates/thala-domain/src/projection.rs:814`）。
   - 若改用 Blocked：`blocked_deadline_passed` 之後會轉成向主 agent 發問（`next_step.rs:5488`～`:5491`），等於製造介入。
   - 需要追補 `Producer::WaitParentIntegration(ClaimId)`、`AuthorizedProducer::WaitParentIntegration(ClaimId)`、`WaitingCondition::ParentIntegration(ClaimId)`（名稱暫擬）各一，以及 projection 的文字。
   - 這牴觸 §1.3「`Producer` 只加 `CreateChild`」，必須由編排者追補。
3. **父 claim 端：取用判定。**
   - 新增 `ClaimFacts.child_outputs: BTreeMap<ClaimId, CandidateId>`（additive）。store 對每個未結案、有 spawn 列的子 claim 載入其 facts，再呼叫 domain 純函式 `child_claim::child_output_ready(&ClaimFacts) -> Option<CandidateId>`。
   - 就緒條件：
     - definitions ok；
     - `criteria_all_satisfied`（以既有 `evaluate_criteria_for_progress` 計算，`next_step.rs:2745`）；
     - current source 等於最新已採信的 candidate；
     - 沒有 current 的 Ready／Launched job，也沒有未對帳的 git 操作；
     - plan 要求 `CreateCandidateRef` 時，ref 已存在（比照 close 的 `candidate_ref_missing`，`:5465`～`:5476`）。
   - hook（`:6142`）改為：有 spawn 列且未結案時，在 `child_outputs` 內就派 integrator `ChildOutput(name)`，否則維持 `WaitChildren`。manifest 綁定 `child_outputs` 的 candidate。
   - 不改 `ChildClaimFact`：它有 10 處 struct literal，含 M2 測試 `m2_domain_type_tests/candidate.rs`、`tests/s17f_worktree.rs`。
   - 每個 tick 都從 facts 重新推導，不持久化「就緒」旗標（計畫 §5.2：不存 phase 或狀態）。
4. **父 claim 端：ship 前守衛（fail-closed）。**
   - 位置同樣在 `:4327` 之前，只在 `facts.child_spawns` 非空時生效。
   - 規則：每個被 ChildClaim 對應到的子 claim，其產出 candidate 都必須在父 current source 的 lineage 內，否則改推 hook 的 producer。
   - lineage 判定：父 candidate 的 origin 是 `JobOutput(job)`，檢查 `job.input.candidate_input`，必要時沿父自己的前一個 candidate 往上追。
   - 目的：補 §1.1 的語意洞，**不讓父 claim 在缺少子產出時進 merge queue**。若只在 close 時檢查就太晚了，merge 已經發生。
   - 子 claim 若已 Reject，同樣走 `ChildNotDone`（第 6 點）。
5. **父 claim 端：close 守衛（第二道防線）。**
   - 位置在 `:3988` 推 `Close` 之前。
   - 每個有 spawn 列的子 claim 必須是 Done，或者「未結案、已就緒、產出在 ship source 的 lineage 內」；否則不 close。

**後段：父 done 時，同一交易用什麼紀錄收尾子 claim**

- 位置：`close_claim_tx` 的 Done 分支，緊鄰 `:8053` 的 reject 級聯，新增 m5 掛點 `cascade_parent_done_tx`。比照 reject 級聯，以 `state_witness_exists` 作為 M5 閘門（`m5.rs(write):1697`）。
- 交易內重新驗證：子 claim 最新已採信的 candidate，必須經由 `candidate_edges`（`child_output` 或 `chain_input`，`write.rs:2827`～`:2861`）連到父 ship 的 source。驗不過就讓整個交易回滾（fail-closed）。
- (b1) **沿用 reject 級聯**：對子 claim 寫 Core `Reject{reason:"parent_done:<parent>"}` decision，再以 reject 結案（幾乎照抄 `cascade_parent_reject_tx`）。
  - 優點：程式最少，不碰 DoneRecord。
  - 缺點：
    - 語意倒置。產出已被採用、已隨父 claim 出貨的子 claim 被標成 reject；計畫 §7.4 的 reject 是「明確停止」。
    - 與第 6 點「子 reject＝失敗」混用同一個 kind，只能靠 reason 字串區分。
    - 報表的 `child_claims` 會顯示「被拒」。
    - cohort outcome 對照把它算成 Rejected（`facts/m5.rs:1453`～`:1456`）。
- (b2) 即 (c′)，見下。

**整體評估**

- **改哪些檔**：
  - domain：`facts.rs`（兩個欄位）、`child_claim.rs`（純函式）、`next_step.rs`（子 claim 端分支、hook、ship 前守衛、close 守衛、三個 enum 變體）、`projection.rs`（文字）；
  - store：`facts.rs`（loader）、`write.rs`（close 交易的 Done 掛點）、`write/m5.rs`（`cascade_parent_done_tx`）；
  - testkit：`builders.rs:672`（機械補欄位）；
  - 文件：m5-spec §4.3a、§11.2 第 6／8 點、§13.4、§13.5、§14.6。
- **新 pub 型別／DDL**：不需要新 pub 型別，也不需要 DDL。需要追補：
  - 兩個 `ClaimFacts` additive 欄位；
  - 三個既有 enum 的 additive 變體；
  - 一個 pub fn；
  - 一個 store 掛點。
- **對第 6 點**：語意不變。子 claim 在父 done 之前被 reject，父 claim 仍是 `Blocked(ChildNotDone)`，不自動重建，也不會被級聯成 Done（守衛 4／5 先擋）。父 reject 的級聯照舊。
- **對 hold**：結算程式不改。子 claim 在父的結案交易內結案：Ready job 被 supersede，Launched job 收到 `stale_attempt` 取消（`write.rs:8042`～`:8043`）。這些 job 終態並 Release 之後，下一輪檢查點寫入 `HoldSettle`／`HoldRelease`。這與第 6 點「級聯不動 hold、等子樹終態才結算」同構。
- **風險**：
  - 子 claim 的「就緒」判定必須與子 claim 自身推導一致，否則會出現「子 claim 等父、父等子」的互等。測試要同時斷言兩邊的 view。
  - 父 claim 載入 facts 時要多讀 N 個子 claim 的 facts（N ≤ `max_children`），成本可接受。
  - 依賴 §4.3 的 integrator 多輸入裁決。

### (c) 子 claim 沿用 `Closure::Done`，但 DoneRecord 不需要 merge

- **現有型別不允許**。`DoneRecord` 的 `ship_candidate`、`merge_operation`、`merge_commit` 都是非 Option 的必填欄位，而且有 `deny_unknown_fields`（`closure.rs:14`～`:21`）。若改成 Option，就是改 pub struct 與 serde 形狀，同時破壞 M1 的 V8（`docs/m1-spec.md:688`）。closure.rs 也不在 §13.5 授權範圍內。**不可行。**
- **(c′) 可行的變形：借用父 claim 的 merge 紀錄。** 父 done 的同一交易對子 claim 寫：

  ```text
  Closure::Done(DoneRecord {
      ship_candidate:     <父的 ship candidate>,
      merge_operation:    <父的 merge 操作>,
      merge_commit:       <父的 merge commit>,
      closing_operations: <子 claim 自己成功的 closing 操作，例如 CreateCandidateRef>,
  })
  ```

  - **型別與 DDL 不必動**：
    - 型別允許，store 也接受。DoneRecord 的欄位沒有任何 SQL 觸發器或程式在讀（經 grep，`closure_json` 只在 0001 的 CHECK 與 loader 出現）。
    - 既有 WP16 測試本來就以捏造的 DoneRecord 直接 `close_claim` 子 claim（`core_loop_tests.rs:1196`、`:1370`；`crates/thala-domain/tests/m5_wp16_child_claims.rs:486`）。
  - **與計畫、規格的對應**：
    - §11.2 第 3 點本來就說「子 claim 的產物是 candidate，由父 claim 整合後才 ship」。子 claim 的產物確實經由父 claim 的 ship candidate 合入 target，而且父的 merge 對帳（V8）已成立。DoneRecord 指向的是真實存在、對帳成功的 merge。
    - 子 claim 的 done 不是子 claim自己推導出來的，而是父 merge 對帳在同交易的確定性後果，與既有 reject 級聯是同一模式。
  - **對第 6 點與 hold**：與 (b) 相同。另外：
    - `claim_spec_inputs` 會把這個子 claim 視為 done（`0006_m5.sql:145`、`measurement.rs:398`）。若不希望子 claim 被當成 `--spec-input`，可另加「只接受根 claim」的條件，由編排者決定。
    - 子 claim 不是 work item（§11.2 第 7 點），cohort outcome 的 Merged 對照不影響分母。
  - **風險（需裁決）**：計畫 §7.4 的 done 寫的是「ship 前驗收標準已在正確 ship candidate 完成」。子 claim 的驗收標準是在子 claim 自己的 candidate 上驗的；integration 層面由父 claim 的驗收標準與 gate 在父的 ship 上驗。這是否符合 done 的定義，是語意上的解讀，必須記入 §14.6 交編排者確認。若不接受，就退回 (b1)。

### (d) 其他做法（含被否決者）

| 做法 | 評估 |
|---|---|
| (d1) 子 claim 直接以 Blocked 停住（`ChildClaimRefusalReason` 加變體，屬 M5 型別、契約成本較低） | 超過 `blocked_ask_after_secs` 會轉成向主 agent 發問（`next_step.rs:5488`～`:5491`），每個子 claim 製造一次介入；「沒有合法自動路徑」的語意也不符。**不建議** |
| (d2) 子 claim 以 `WaitQueueTurn` 等父（零新變體） | 畫面顯示「等待 merge queue 輪次」，誤導操作者；而且必須確保它不送 `ClaimReady`。**不建議** |
| (d3) 子 claim 就緒時立即以 reject（reason＝`output_ready`）自行結案，父 claim 以 reason 字串判斷成功 | 字串判斷是 fail-open：主 agent 以 `thala cancel P~p1 --reason output_ready…` 就能把被取消的子 claim 偽裝成成功（cancel 的 reason 由使用者提供，`write.rs:8068` `cancel_claim`）。也與第 6 點衝突。**不建議** |
| (d4) 給子授權 ship 類操作，或讓子 claim 合入另一條分支 | 前者違反 §11.2 第 3 點；後者被 `claims_parent_open_same_target`（`0006_m5.sql:129`）擋下，也是放寬授權。**禁止** |
| (d5) 父 done 時不收尾子 claim | hold 永不結算，子 claim 留在 queue，即 §2.2 的全部後果。**不可接受** |
| (d6) 不建子 claim，把 producer 改成父 claim 自己的 stage | 違反 m5-owner-13（Core 自動建立子 claim）與 §11.2 第 9 點 (a)。**不可行** |
| (d7) 子授權寫入守衛（附加項，不是替代方案） | `insert_authorization_version_tx` 對有 spawn 列的 claim 要求 `authorization_within(新, 父最新)`，堵住 §2.2 第 4 點的 fail-open。**建議併入**，任何方案都適用 |

---

## 4. 推薦方案與子任務

### 4.1 推薦：(b-core)＋(c′)

「子 claim 驗收標準滿足後等待父整合；父 claim 在 ship 前確認子產出都已在自己的 lineage 內；父 done 的同一交易以父的 merge 紀錄把子 claim 標成 done」，另附 (d7)。

理由：

- **不放寬子授權**：子 claim 永遠不推出 FormShipCandidate／Merge，也不再發 `RejectOrAdjustAuthorization`。(d7) 另外堵住 CLI 直接放寬子授權的路徑。
- **單一狀態權威**：
  - 「就緒」每個 tick 從子 claim 的 facts 重新推導，不持久化。
  - 子 claim 的 done 由父的 merge 對帳在同交易內確定。
  - store 在交易內以 `candidate_edges` 再驗一次。
- **fail-closed**：
  - 不就緒就等；有任何子 claim 未整合，父 claim 就不進 merge queue。
  - close 前再擋一次；交易內驗不過整體回滾。
  - 子 claim reject 維持 `ChildNotDone`。
- **不新增 Closure、不動 DDL、不碰 0001～0005**。結案仍只有 done／reject，V8 仍成立，因為 done 的唯一來源仍是 merge 對帳。
- **hold 結算程式零修改**：子 claim 隨父 claim 一起結案，下一輪檢查點即可結算。
- **M1～M4 行為不變**：新邏輯全部以 `spawn_record.is_some()`／`child_spawns` 非空作為閘門，舊子 claim 沒有 spawn 列。

需要編排者裁決（建議記入 §14.6 WP16 列）：

1. (c′) 的語意是否接受：子 claim 的 DoneRecord 借用父的 ship／merge。不接受則改 (b1)。
2. 追補的契約：`ClaimFacts.spawn_record`、`ClaimFacts.child_outputs`、`Producer`／`AuthorizedProducer::WaitParentIntegration`、`WaitingCondition::ParentIntegration`（名稱暫擬，需過 naming lint 並在 §4.3a 宣告）、pub fn `child_output_ready`、store 掛點 `cascade_parent_done_tx`、(d7) 寫入守衛。另需修正 §1.3 的「`Producer` 只加 `CreateChild`」與 §13.5 的列。
3. §11.2 第 8 點的措詞改為實際行為（§2.3）。
4. done 的子 claim 能否作為 `--spec-input`。

### 4.2 子任務切分（依依賴順序）

| # | 子任務 | 內容 | 驗收（具名測試建議） |
|---|---|---|---|
| T1 | 契約追補（編排者／文件） | m5-spec §4.3a 宣告上述欄位與變體；§11.2 第 6／8 點、§13.4 新掛點「父 done 級聯」、§13.5 新列（next_step.rs 四處、facts.rs、projection.rs、store facts.rs／write.rs／write/m5.rs、builders.rs）、§14.6 列；naming lint 重生 | `naming_lint` 綠；F-NAM1 |
| T2 | domain 型別與純函式（WP1 性質） | `ClaimFacts` 兩欄（serde default／skip）；三個 enum 變體與 projection 文字；`child_output_ready`；lineage 判定函式 `child_output_integrated(parent_facts, output)` | `m5_wp16_child_output_ready_requires_all_criteria_refs_and_no_running_job`；`m5_wp16_child_output_not_ready_after_spec_change`；`m5_wp16_child_output_integrated_follows_job_input_chain`；F-CHD12（M1～M4 期望逐字不變） |
| T3 | store 讀取與寫入（WP3 性質） | loader 填 `spawn_record` 與 `child_outputs`；`close_claim_tx` Done 分支的 `cascade_parent_done_tx`（交易內以 `candidate_edges` 再驗、借用父 DoneRecord、`closing_operations` 取子 claim 自己的）；(d7) 子授權寫入守衛 | `m5_wp16_parent_done_closes_integrated_children_in_same_transaction`；`m5_wp16_parent_done_aborts_when_child_output_not_in_ship_lineage`；`m5_wp16_child_authorization_widening_is_refused`；kill 注入：父結案交易任一點中斷，父子都不會只有一方結案 |
| T4 | next_step 接線（WP16） | 子 claim 端 ship 前分支（`WaitParentIntegration`，已在 queue 時送 `ClaimNotReady`）；hook 改讀 `child_outputs`；父 ship 前守衛；父 close 守衛 | `m5_wp16_spawned_child_waits_parent_instead_of_merge_queue`（view 不含 Ask／FormShip／MergeQueueTurn）；`m5_wp16_parent_not_enqueued_until_all_child_outputs_integrated`；`m5_wp16_rejected_child_still_blocks_parent_child_not_done`（第 6 點回歸）；既有 `m5_chd9_*`／`m5_chd10_*` 不變 |
| T5 | integrator 多子輸入（gap 3／4，**獨立裁決**） | 見 §4.3 | 依裁決 |
| T6 | Core 接線與 doctor（WP7／WP16） | Core 依新 `WaitingCondition` 不需新分派；`ClaimNotReady` 事件正常套用；建議另加 doctor「子 claim 長時間等待父整合」（可選） | `m5_wp16_child_waiting_parent_has_no_main_agent_question` |
| T7 | F-WF5 端到端後半（WP16-11） | 延伸報告分支測試，見下 | 見下 |

**T7 端到端驗收（以 production `run_tick`＋`m5_hold_checkpoint`、真 Git repo）**

1. 子 claim 走完 planner→builder→unit gate 之後：
   - 兩個子 claim 的 view 都只有 `Waiting(ParentIntegration(P))`；
   - 沒有任何 `AskMainAgent`；
   - `merge_queue` 表沒有子 claim 列；
   - 子授權仍不含 ship 類操作。
2. 父 claim 派出 integrator（`ChildOutput`），產出的 candidate lineage 涵蓋 p1、p2（依 T5 的方案），之後依序跑 unit gate、review（若有）、進 queue、ship、本機 merge。
3. 父 claim `Closure::Done`：
   - **同一交易**內 P~p1、P~p2 都是 `Closure::Done`，DoneRecord 的 ship／merge 等於父的；
   - 子 claim 的 candidate ref 保留到父結案後才起算（F-GC1 的 WF5 版）。
4. 下一輪檢查點：
   - 每個子 claim 各寫 `hold_settle`（＝子 settle 合計）與 `hold_release`（＝30−settle）；
   - 父 budget 的 remaining 回補；
   - 子 budget 封存；
   - 重跑檢查點不再寫入。
5. 反例：
   - 子 claim 先被 reject → 父 claim `Blocked(ChildNotDone)`，不會被級聯成 Done；
   - 以 CLI 放寬子授權 → 被拒；
   - 只整合一個子產出 → 父 claim 不進 queue。
6. 命令：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`（含 `--features test-support`）、`cargo test`（domain／store／daemon）、`cargo check --workspace --target x86_64-pc-windows-gnu`。

### 4.3 依賴：integrator 多子輸入（上一輪 gap 3／4）

- `InputManifest.candidate_input` 是單值（`crates/thala-domain/src/job.rs:149`），hook 對每個子 claim 各推一個 `build` ReadyJob。同一 stage、不同綁定的 ReadyJob 會被 `duplicate_ready_stage_conflicts`（`job.rs:1151` 起）全部去掉，結果是 `NoLegalPath`。
- 即使不去重，第二個 integrator 的 candidate 也不會帶有第一個子產出，T4 的 ship 前守衛會一直不通過（互相覆蓋）。
- 可選方向（交編排者）：
  - (i) InputManifest additive `child_inputs: BTreeMap<ChildName, CandidateId>`，在 `FanIn::AllOf{Children}` 全部就緒後**只派一次** integrator，與 workflow 的 fan-in 宣告一致；
  - (ii) 串接：integrator 以 `CurrentCandidate` 為主輸入，逐一併入子產出。
- `CandidateOrigin::ChildOutput(ClaimId)` 只能表達一個子 claim。若選 (i)，origin 維持 `JobOutput`，以 `chain_input`／新邊表達多個父 candidate，需要決定是否接受（規格 §11.2 第 9 點 (a) 的措詞也要配合修改）。
- 本結案方案不依賴這個裁決的結果，但 **F-WF5（N=2）轉綠需要它**。

---

## 5. 附帶發現（不屬本題，但會影響裁決）

1. **merge queue 跨 claim 阻塞**（§2.2 第 3 點）。現況下，任何 Core 建立的非 SatisfyUntilDone 子 claim 一旦驗收標準全滿足，就會佔住 trial branch 的 queue 首位，擋住 cohort claim。在 T4 之前，**不宜在凍結期間的 trial branch 上跑 F-WF5 類的實機樣本**。
2. **子授權可被直接放寬**（§2.2 第 4 點，(d7)）。§11.2 第 5a 點的不變式只在父授權變更路徑上成立。
3. **父 ChildClaim 驗收標準不綁子產出**（§1.1）。MachineGate evidence 的 `criteria` 涵蓋同 gate 的全部驗收標準，所以父 claim 可以用自己的 gate evidence「滿足」AC-pN 而完全不取用子產出。T4 的 ship 前守衛就是為此而設；若不採本方案，也應另行處理。
4. **舊式子 claim（無 spawn 列）被 reject 也會派 integrator**（`next_step.rs:6145`～`:6157` 只看 `closure.is_some()`）。這是 M1 行為，F-CHD9 刻意保留，在此僅記錄。
5. **規格措詞偏差**（§2.3）：Merge／FormShipCandidate 不足時的實際行為是 `Ask(RejectOrAdjustAuthorization)`，不是 `AuthorizationInsufficient`。
