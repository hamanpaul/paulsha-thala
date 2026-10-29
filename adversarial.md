# WP16 子 claim 結案方案裁決草案：對抗審查

- 基準：`74664095ae8f9c254309eac71d283c5e07b6e80e`（detached）。輸入：`origin/m5-cloud-analysis/wp16-child-close:analysis.md`、`origin/m5-cloud-report/m5-workflow-samples-children-r12` 的 `cloud-report.md` 與 `workflow_samples_tests.rs`、`docs/m5-spec.md` §1.3、§4.0、§4.3a、§11.2、§12.2、§13.4、§13.5、計畫 `docs/refactor-plan-v0.3.10.txt` §5.4、§7.4。
- 方法：唯讀靜態閱讀與 grep，沒有跑 cargo。行號都以本基準核對。簡稱沿用分析報告：`next_step.rs`＝`crates/thala-domain/src/next_step.rs`，`write.rs`＝`crates/thala-store/src/write.rs`，`m5.rs(write)`＝`crates/thala-store/src/write/m5.rs`，`facts.rs(store)`＝`crates/thala-store/src/facts.rs`，`core_loop.rs`＝`crates/thala-daemon/src/core_loop.rs`。
- 嚴重度：**P0**＝會造成不可逆的錯誤狀態，或 builder 必定停工；**P1**＝契約或規格缺口，builder 依 §4.0 第 7 點會停工；**P2**＝品質或雜訊問題。

## 0. 結論摘要

**有條件可行。** (b-core)＋(c′)＋(d7)＋(i) 的大方向成立：不新增 Closure、不動 DDL、不放寬子授權，父 done 與子 done 可以在同一個 store 交易內寫入。但草案有 6 個 P0 漏洞，照原樣交給 builder，會出現下列錯誤狀態：

1. **父 claim merge 之後永久無法結案。**
2. **子 claim 成為孤兒，hold 永不結算。**
3. **production 的 integrator 根本讀不到子產出。**

| # | 漏洞 | 後果 |
|---|---|---|
| P0-A | 就緒的子 claim 在父 merge 的**同一 tick** 內走 Resync，這段推導排在 :4327 之前 | 父已 merge（不可逆），交易內再驗失敗而回滾。Core 只印一行 `eprintln`，父 claim 永遠不 close |
| P0-B | 「驗不過整體回滾」用在 merge **之後** | 只要有一個子 claim 在 merge 後改變（被 cancel、spec 變更後未再對應、Resync），父 claim 就永久卡住 |
| P0-C | 草案的級聯只結案「已整合」的子 claim | 被 spec 變更取消對應、或從未整合的子 claim 成為孤兒：等待一個已結案的父 claim，hold 永不結算 |
| P0-D | 子 claim 的 `required_closing_operations` 只會在 merge 之後推導 | 子 claim 永遠不 merge，DoneRecord 會少掉必要的 closing 操作；「取子 claim 自己的」沒有定義 |
| P0-E | 既有的單一 ChildOutput 路徑把**別的 claim 的 candidate** 放進 `candidate_input`；prompt 也沒有子產出 | production 的 launch 解析不到 ref，job 停在 Ready；harvest 判 BranchMutation。F-WF5 的 fake harness 繞過 launch，綠燈不代表可用，F-WF8 會紅 |
| P0-F | 子 claim 在 merge queue 內被級聯結案 | 結案交易不清 queue，loader 也不濾掉已結案者，trial branch 的 queue 首位永久被佔 |

另外：

- (c′)「子 claim 借用父的 DoneRecord」與「父 claim 取用**未結案**子 claim 的產出」直接觸及計畫 §7.4 的 done 定義與 §5.4 的「parent 只依賴 child terminal artifact」。依 CLAUDE.md「衝突本身要回報，不自行裁決」，這兩點需要 **owner 確認**，不能只是編排者裁決。
- 草案第 4 點寫的「維持既有根 claim 規則」**不存在**，必須新增。

各題細節見 §1～§7。修訂後的子任務清單見 §6。

---

## 1. 父 done 由誰、在哪個交易寫入；能否同交易級聯；kill／重啟（第 1 題）

### 1.1 寫入鏈

1. **merge**：Core 在 `process_claim` 內**同步**執行 Merge git 操作（`core_loop.rs:848`～`:860`，`run_git_operation_with_state`）。target tip 當下就移動。
2. **對帳與推導**：下一次推導時，domain 依 git history 判定 `MergeReconciliation::Done|ReceiptMissingRecovered`（`next_step.rs:3931`～`:3995`），推出 `Producer::Close(DoneRecord)`，再轉成 `Derivation::Close(Closure::Done)`（`:5478`～`:5481`）。
3. **寫入**：Core 呼叫 `close_claim_with_retention`（`core_loop.rs:676`～`:688`）。它是單一 IMMEDIATE 交易（`write.rs:7952`～`:7969`），內部呼叫 `close_claim_tx`（`:7972`）。

production 只有兩處寫 closure：`close_claim_tx` 的 UPDATE（`write.rs:7985`），以及經 `cancel_claim` 走的 reject（`:8068`）。`rediscover.rs` 只處理 job 程序，不會結案 claim。

### 1.2 同交易級聯可行

- `close_claim_tx` 的 Done 分支緊鄰既有的 reject 級聯掛點（`write.rs:8053`～`:8056`），加 `cascade_parent_done_tx` 就和父 closure 在同一交易。
- 交易內任一點被 kill → SQLite 整體回滾，父子都維持未結案。重啟後 merge 對帳由 git history 重推，會再次推出 Close，具冪等性。
- **所以單靠 kill，不會出現「只有父或只有子結案」。**

### 1.3 但設計漏洞會造成單邊結案或永不結案

**P0-A：就緒子 claim 在父 merge 同一 tick 內 Resync**

觸發鏈：

1. Resync 推導（`next_step.rs:4114`～`:4154`，呼叫 `resync_required` `:4135`）位在 criteria 迴圈與草案的插入點 `:4327` **之前**。
2. `resync_required`（`:3741`～`:3810`）只要求三件事：base≠tip、授權含 Resync（`:3762`～`:3769`）、對到的 gate 有 `Surface::Base`（`:3780`～`:3797`）。
3. 子授權刻意保留 Resync（m5-spec `:1023`、`:4347`）。testkit 的 `unit` gate 就帶 Base（`crates/thala-testkit/src/builders.rs:433`）。
4. open claims 依 `created_seq` 排序（`facts.rs(store):2099`），所以同一 tick 內子 claim 排在父之後處理。每個 claim 處理前都會先 `sync_target_tip`（`core_loop.rs:384`），子 claim 看到的是父 merge 後的新 tip。
5. 子 claim 因此推出 Resync，產生新的已採信 candidate。
6. 下一 tick 父 claim close：級聯的再驗「子最新已採信 candidate ∈ ship lineage」失敗 → 回滾 → `process_claim` 的錯誤只被 `eprintln`（`core_loop.rs:390`～`:399`）。
7. 結果：父 claim **merge 已入 target，卻永遠不結案**。沒有 view、沒有 doctor、沒有提問。

補充：

- merge 之前也有同樣問題：cohort claim 在 trial branch 上每 merge 一次，所有就緒子 claim 都會 Resync，父 claim 的整合一直失效，形成 livelock。
- F-WF5 抓不到這條路徑：父授權沿用 testkit 預設，不含 Resync（`builders.rs:541`～`:545`）。
- **修正**：spawned 子 claim 的「等待父整合」分支必須放在 Resync 段（`:4114`）**之前**。`child_output_ready` 必須正好等於這個分支的進入條件，做成同一個 pure fn，父子兩邊共用。

**P0-B：merge 之後不得回滾**

- Close 只在 merge 對帳之後才會推出，這時回滾就等於永久卡住。
- 除 P0-A 外，至少還有兩條路徑：
  - **(1)** 主 agent 在父 merge 之後、close 之前 `thala cancel P~p1`。`cancel_claim` 隨時可用（`write.rs:8068`）。草案的 close 守衛會因此把父擋成 `ChildNotDone`。
  - **(2)** 子 claim 在 merge 後出現新的 job 或 candidate（gate revision 變更、spec 變更等）。
- **修正**：
  - fail-closed 只能放在 **merge 前**的守衛（ship 前／enqueue 前）。
  - merge 後的級聯一律不回滾父 claim，而是把子 claim 分區處理：
    - 「已整合」→ `Done`（借用父的紀錄）；
    - 其他未結案的 spawned 子 claim → 沿用既有 reject 級聯語意（先寫 Core `Reject{parent_closed:<P>}` decision 再結案，`m5.rs(write):1691`～`:1733`）；
    - 已 reject 的子 claim 維持原狀。
  - store 真的不一致時回 Err，但 Core 必須另外寫入 Blocked view 與 doctor，不能只 `eprintln`。

**P0-C：孤兒子 claim**

- §11.2 第 6 點的回復路徑是「主 agent 核准 spec 變更，重新規劃不依賴該子 claim」。plan 改版之後，舊子 claim 不再被任何 ChildClaim 驗收標準對應。
- 草案的 ship 前守衛只看「被 ChildClaim 對應到的子 claim」，級聯也只收「已整合」者，這個子 claim 會永遠留在 `Waiting(ParentIntegration(已結案的 P))`。
- 後果：
  - hold 的 `budget_holds_settle_subtree_final` 要求子 claim 已結案（`0006_m5.sql:671`），所以 hold 永不結算；
  - ops 稽核一直看到開放中的 claim。
- 修正同 P0-B 的分區級聯。

---

## 2. hold 結算、F-GC1、F-CHD10 在新方案下是否仍正確（第 2 題）

- **hold**：仍正確，前提是 P0-B／C 修正後，父結案時**所有** spawned 子 claim 都會結案。
  - `settle_holds` 全域掃描 `load_reservation_audit`（`core_loop.rs:9776`～`:9797`；`crates/thala-store/src/facts/m5.rs:1683`～`:1695`），不依父 claim 是否 open。
  - 觸發器只要求子 claim 已結案、子 budget 的 reservation 都已 release（`0006_m5.sql:668`～`:677`），也沒有父未結案的條件。
  - 等待中的子 claim 沒有 job。級聯走既有 `close_claim_tx`，會 supersede Ready job、對 Launched job 寫 `stale_attempt` 取消（`write.rs:8024`～`:8047`），下一輪檢查點即可結算。
- **F-GC1**：仍正確。
  - 級聯在同一交易對子 claim 的 `candidate_refs` 設 `retain_until = 父 closure + retention`（`write.rs:7993`～`:7996`）。
  - 父 open 時的阻擋仍來自 `ParentClaimOpen`。
  - 既有 `s17f_7_child_candidate_ref_retained_until_parent_closed`（`crates/thala-daemon/tests/m5_wp16/core_loop_tests.rs:1178`）直接 `close_claim` 子 claim，Done 級聯對它是 no-op，不受影響。
  - 但 F-WF5 列的「子結案即回收」（m5-spec `:4735`）在新方案下不再出現（子 claim 不會先於父結案），列文要改寫。
- **F-CHD10**：不受影響。
  - `cascade_parent_reject_tx` 只取未結案子 claim（`m5.rs(write):1697`～`:1703`）。
  - done 級聯與 reject 級聯由 `closure_kind IS NULL` 的 UPDATE 守衛互斥（`write.rs:7985`）。
- **P2**：級聯結案的子 claim 仍在同一 tick 開頭載入的 `open_claims` 裡（`core_loop.rs:365`）。之後推導會回 `Close(既有 closure)`（`next_step.rs:2089`～`:2091`），Core 再 close 一次就印「已結案」錯誤。既有 reject 級聯也有這個問題；建議把 AlreadyClosed 視為 Ok。

---

## 3. (i) 多 child_output 邊與既有 candidate_edges、lineage、ship_eligibility、resync／archive（第 3 題）

1. **唯一鍵不衝突。**
   - `candidate_edges` 的 PK 是 `(parent_candidate_id, child_candidate_id, kind)`，CHECK 已含 `child_output`（`crates/thala-store/migrations/0002_m2.sql:83`～`:88`）。
   - 同一個 integrator candidate 對 N 個不同子 candidate 各寫一條邊，彼此不衝突。FK 允許跨 claim。
2. **`write.rs` 的 origin↔邊一致性。**
   - 目前沒有任何 production 讀者。edges 只在 `write.rs:2857`、`:6771` 寫入，經 grep 確認 store、domain、daemon 都不讀。唯一的斷言是測試 `crates/thala-store/tests/write_transitions.rs:1400`～`:1470`（每個 origin 恰一條邊；`child_inputs` 為空時不變）。
   - 要改的是 `insert_candidate_with_touched_paths_tx` 的 `edge: Option<…>`（`write.rs:2827`～`:2855`），改成 Vec。
   - **P1**：JobOutput 分支要從 manifest 的 `$.child_inputs` 讀子 candidate，只驗靜態事實：
     - candidate 存在；
     - 屬於 `<parent>~<name>`，且該子 claim 有 spawn 列；
     - 已採信。
   - **不得**沿用 ChildOutput 分支的「子 claim 最新已採信者」規則（`:2833`～`:2843`）。否則子 claim 一旦有更新的 candidate，harvest 交易就整體回滾，job 永遠收不到結果，reservation 不 release，hold 永不結算。
   - (i) 的 integrator `candidate_input` 必須是 None（或父自己的 current candidate），避免對同一個子 candidate 同時寫 `chain_input` 和 `child_output` 兩條邊。
3. **lineage 推導有兩個權威。**
   - domain 的 `child_output_integrated` 靠 job manifest 往上追。
   - 草案的 store 再驗靠 `candidate_edges`。
   - 兩者一旦分歧就觸發 P0-B。
   - **P1**：`selection` 邊連的是「未選中→選中」（`write.rs:6762`～`:6775`），不是內容祖先。對所有 kind 做 recursive CTE 會 fail-open。
   - 建議：store 在交易內以 tx 載入 facts，呼叫同一個 domain fn；或 CTE 明確排除 `selection`，並加等價性測試。
   - 走訪規則：
     - `JobOutput`：取 `job.input.candidate_input` 與 `child_inputs`；
     - `Resync`／`ConflictResolution`／`Archive`：取 `from`；
     - legacy `ChildOutput`：照舊；
     - `Imported`：停止。
   - `facts.jobs` 會載入全部 job（`facts.rs(store):390`～`:394`），追得到舊的 integrator manifest。
4. **ship_eligibility 不受影響**：它不讀 edges。**resync／archive**：父 candidate 之後的 Resync／Archive 邊仍連回 integrator candidate，走訪可穿越。級聯應以 `ship.source` 為起點，不能用 current source（Archive 是 merge 後的 closing 操作）。
5. **P1**：cleanup 保護。`load_cleanup_candidate_references`（`facts.rs(store):2329`～`:2341`）只讀 `$.candidate_input`／`$.ship_candidate_input`，所以 `child_inputs` 引用的子 candidate 不受 worktree cleanup 保護。子 claim 的 terminal 保護（`:2348`～`:2365`）只涵蓋最新一個已採信者。要加 `json_each($.child_inputs)`。
6. **P0-E（(i) 之外、但直接相關）：production 的 integrator 讀不到子產出。**
   - `input_manifest` 對 ChildOutput 取子 claim 的 `terminal_candidate`（`next_step.rs:6894`～`:6899`），但父 facts 只載入**自己的** candidates 與 refs（`facts.rs(store):255`～`:260`、`:2770`～`:2777`）。
   - launch 的 `checkout_for_job` 以父的 `candidate_refs` 解析（`crates/thala-daemon/src/launch.rs:1660`～`:1667`）→「candidate ref 無法解析」→ job 停在 Ready。
   - harvest 找不到輸入 candidate → BranchMutation（`crates/thala-daemon/src/harvest.rs:598`～`:607`）。
   - `build_prompt`（`launch.rs:1761`）完全沒有子產出資訊。
   - r12 測試直接呼叫 `write::begin_launch`／`launch_job`（`workflow_samples_tests.rs:342`～`:350`），繞過 launch，所以 F-WF5 綠燈不保證 F-WF8（RC 實機）可行。
   - 草案「單一子輸入的既有路徑不變」等於保留一條壞掉的路徑。
   - 建議：
     - (i) 以「子 claim 有 spawn 列」為閘門，而不是以 N≥2 為閘門，讓 N=1 也走同一路徑；
     - 另開子任務補 launch 的子產出 materialize（子 candidate ref 解析加 prompt 列出 commit）。這需要追補 §13.5（`launch.rs` 的 `checkout_for_job`／`build_prompt`、`harvest.rs` base 判定）。
     - 若延後，必須在 §14.6 記「F-WF8 前必補」。
   - 另外，「lineage＝宣告的輸入」並不證明內容真的被合入。可選：以 `GitHistoryPort` 檢查子 commit 是否為父 candidate commit 的祖先。

---

## 4. naming lint（第 4 題）

- **lint 只檢查型別名。**
  - Rust 端只抓 `pub struct|enum|trait` 的**型別名**（`crates/thala-domain/tests/naming_lint.rs:62`～`:64`）。
  - 規格端要求「所有規格 code block 型別集合 == `EXACT_WHITELIST`」（`spec_types_are_whitelisted`，同檔 `spec_type_names` 起）。
  - **變體、欄位、fn 都不受檢**。
- **草案涉及的型別都已在白名單內**：`Producer`、`AuthorizedProducer`、`ScheduledProducer`、`WaitingCondition`、`ClaimFacts`、`InputManifest`、`ChildClaimSpawnRecord`、`CandidateOrigin`，各 1 筆（`naming.rs` 的 `EXACT_WHITELIST`）。所以：
  - 不寫規格也能編譯，lint 也會過；
  - 在 m5-spec 的 code block 重宣告這些既有型別也不會破壞相等性（去重後集合不變）。
- **風險**：builder 若新增任何 pub 型別（例如 `ChildOutputReadiness`、`ParentIntegrationRecord`），就必須同時在規格 code block 宣告並重生 `EXACT_WHITELIST`。`naming.rs` 是 WP0 凍結檔（§13.5 第 17 列）。**停工條件：不新增 pub 型別。**
- **Markdown 散文**：黑名單以 ASCII 詞邊界、大小寫敏感比對（`Work`、`Phase`、`Batch`、`Policy`、`Observation`…，`naming.rs:1074`～`:1095`）。新增散文要避開這些詞，「work item」小寫可以。
- **流程面（不是 lint）**：§4.0 第 1、5 點與先例（`child_spawns`）要求在 §4.3a code block 列出 additive 欄位與變體。需要列的有：
  - `ClaimFacts.spawn_record`、`ClaimFacts.child_outputs`；
  - `Producer::WaitParentIntegration`、`AuthorizedProducer::WaitParentIntegration`；
  - `WaitingCondition::ParentIntegration`；
  - `InputManifest.child_inputs`；
  - `child_output_ready`、`child_output_integrated`。
- **P1：草案漏列 `ScheduledProducer`。**
  - 轉換鏈是 `Producer`→`AuthorizedProducer`→`ScheduledProducer`（`next_step.rs:1998`～`:2050`、`:5131`、`:5375`）。
  - 建議明寫「`ScheduledProducer` 不加變體，用既有 `ScheduledProducer::Waiting(WaitingCondition::ParentIntegration(_))`」。
- **projection 文字**：`action_label` 對 `WaitingCondition` 做窮舉 match（`crates/thala-domain/src/projection.rs:801`～`:822`），必須補文字，例如「等待父 claim 整合」。這處不在 §13.5 授權範圍內（第 9／28 列只涵蓋特定項），需要追補。
- **P2：降版相容。** `WaitingCondition`（`deny_unknown_fields`，`next_step.rs:52`）會進 persisted view；`InputManifest`（`deny_unknown_fields`，`crates/thala-domain/src/job.rs:143`）會進 `jobs.input_manifest_json`，由 `facts.rs(store):397` decode。新值寫入後，舊 binary 讀不了。比照 `expected_build` 的先例，記入 §14.6。

---

## 5. M1～M4 既有測試、F-CHD9、F-CHD10 會不會改期望（第 5 題）

- **期望值**：若所有新邏輯都以 spawn 列為閘門，M1～M4 測試的期望不變。
- **機械補欄位量比草案估計的大很多。**
  - `InputManifest` 沒有 `Default`，又有 `deny_unknown_fields`。struct literal 有 **77 處、分布在 42 個檔案**，多數是 M1～M4 測試與凍結檔，例如 `crates/thala-domain/tests/s9_skill_pinning.rs`、`m3_pending_ready.rs`、`c2_lineage_chain.rs`、`harvest.rs`、`launch.rs`、`gates.rs`、`crates/thala-testkit/src/fixture_writer.rs`。
  - `ClaimFacts` 的 literal 只有 2 處（`crates/thala-domain/src/facts.rs:298`、`builders.rs:672`），另加 store loader 一處（`facts.rs(store):2316`）。
- **F-CHD12 的 diff 白名單**（m5-spec `:4751`）目前只允許機械補 `child_spawns`／`child_claim_allowance`，必須追加 `child_inputs`、`spawn_record`、`child_outputs`；§13.5 也要以第 20 列（17 處 `ForgeFetchRecord`）為先例，授權 `job.rs` 與這批機械修改。**不追補，builder 必定停工。**
- **WP16 既有測試**：
  - `m5_chd13_spawned_child_keeps_wait_and_child_output`（`crates/thala-domain/tests/m5_wp16_child_claims.rs:476`～`:494`，期望值在 `:342`～`:363`）斷言兩件事：
    - spawned 且未結案 → `WaitChildren`；
    - spawned 且 Done → integrator 帶 `candidate_input=Some(子 candidate)`。
  - 只要 `child_outputs` 為空、hook 保留 Done 分支，這個測試不變。若採 P0-E 的統一路徑（spawned 一律走 `child_inputs`），期望會改，需要明示授權。
  - `m5_chd9_*`（`:365`～`:406`）、F-CHD10（`core_loop_tests.rs:1792`）不變。
  - `m5_chd7`／F-GC1 直接以捏造的 DoneRecord 結案子 claim（`core_loop_tests.rs:1370`～`:1378`、`:1196`），Done 級聯是 no-op，不變。
- **P1：r12 測試第 (3) 段與新設計矛盾。** 它斷言 3 個 tick 後子 claim 已經 `Done`（`workflow_samples_tests.rs:747`～`:770`），但新設計下子 claim 要到父 done 才結案。CC6 必須**改寫**這段斷言，不能只在後面延伸。

---

## 6. 子任務修訂（第 6 題）

草案的切分遺漏：

- CC0 的規格與契約追補；
- `ScheduledProducer` 與 projection；
- cleanup refs；
- `--spec-input` 的根 claim 規則；
- launch 與 prompt；
- F-CHD12 白名單；
- kill 注入的機制；
- Resync 排序。

另外 CC4 要拆出「merge 前守衛／merge 後分區級聯」。修訂如下（依序；每項都要通過 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`（含 `--features thala-daemon/test-support`）、相關 `cargo test`、`cargo check --workspace --target x86_64-pc-windows-gnu`）：

| # | 內容 | 檔案 | 具名測試 | 停工條件 |
|---|---|---|---|---|
| CC0（編排者，docs） | 規格與契約追補：①§4.3a code block 列出 §4 列的欄位、變體與 fn，並註明「`ScheduledProducer` 不加變體」。②修 §1.3「`Producer` 只加 `CreateChild`」。③改寫 §11.2 第 3、6、8、9(a) 點：第 6 點寫 merge 後的分區級聯；第 9(a) 點由 `CandidateOrigin::ChildOutput` 改為 JobOutput＋`child_output` 邊。④§11.2 第 10 點新增「`--spec-input` 只收根 claim」。⑤改寫 §12.2 的 F-WF5，F-CHD12 白名單加三個欄位，新增本表的 fixture 列。⑥§13.4 新掛點「父 done 級聯」與「子 claim 等待分支（Resync 段之前）」。⑦§13.5 新列：`next_step.rs` 各處、domain `facts.rs`、`projection.rs`（`action_label`）、`job.rs`＋77 處機械 literal、store `facts.rs`（loader 與 cleanup refs）、`write.rs`（`:2827` 邊、`:8053` Done 掛點、`:2039` 授權守衛）、`m5.rs(write)`、`measurement.rs`、testkit 的 `builders`／`fixture_writer`／`strategies`、（若不延後）`launch.rs`／`harvest.rs`。⑧§0.4／§14.6 記 (c′) 與「terminal artifact」的解讀、降版相容、r12 的 spec_gap 2／5／6／7。⑨同時把 (c′) 交 owner 確認（計畫 §7.4 `txt:701`～`:703`、§5.4 `:565`） | `docs/m5-spec.md`、`changelog.d/*` | `naming_lint` 全綠（F-NAM1）；`policy_check` 帶 PR 參數 | owner 不接受 (c′) → 改 (b1)，重訂 CC2 |
| CC1 domain | ①`ClaimFacts.spawn_record`、`child_outputs`（serde default＋skip）。②三個 enum 變體與 projection 文字。③`child_output_ready`：definitions ok、驗收標準全滿足、current source＝最新已採信、沒有 current 的 Ready／Launched job、沒有未對帳的 git 操作、不在 merge queue、plan 要求的 closing 操作 ⊆ {CreateCandidateRef} 且已在就緒的 candidate 上成功、Git candidate 有 live ref。④`child_output_integrated`：只走 JobOutput／Resync／ConflictResolution／Archive／legacy ChildOutput，**不走 selection**。⑤`InputManifest.child_inputs` | `facts.rs`、`next_step.rs`（型別段）、`projection.rs`、`job.rs`、`child_claim.rs`；機械 literal | `m5_wp16_child_output_ready_requires_all_criteria_no_job_no_queue`、`m5_wp16_child_output_not_ready_after_spec_change`、`m5_wp16_child_output_requires_closing_ops_subset`、`m5_wp16_child_output_integrated_follows_resync_and_job_inputs_not_selection`、`m5_wp16_input_manifest_digest_unchanged_without_child_inputs`（golden digest）、`m5_wp16_waiting_parent_integration_round_trip` | 需要新 pub 型別；M1～M4 期望值變動 |
| CC2 store | ①loader：`spawn_record`（`child_claim_spawns WHERE child_claim_id`）；`child_outputs`（對未結案的 spawned 子 claim 載入 facts，呼叫 CC1 的 fn）。②cleanup refs 加 `json_each($.child_inputs)`。③`cascade_parent_done_tx`：以 tx 內 facts 呼叫同一個 domain fn 分區（已整合 → Done，借用父的紀錄，closing 操作取子 claim 在就緒 candidate 上成功的那些；其他未結案 → Core `Reject{parent_closed:<P>}`），**不回滾父的 Done**。④(d7)：`insert_authorization_version_tx`（`write.rs:2039`）對有 spawn 列者要求 `authorization_within(新, rederive(父最新, 子最新))`；spawn 的 v1 寫入（`m5.rs(write):1465`）在 spawn 列之前，天然略過；narrow（`:1632`）必須仍通過 | `facts.rs(store)`、`facts/m5.rs`、`write.rs`、`m5.rs(write)` | `m5_wp16_parent_done_closes_integrated_children_same_transaction`（closure_seq／unix 相同）、`m5_wp16_parent_done_rejects_unintegrated_open_child`、`m5_wp16_parent_done_never_rolls_back_after_merge`、`m5_wp16_child_authorization_widening_is_refused`、F-CHD14 仍綠、`m5_wp16_cleanup_protects_child_inputs` | 需要 DDL 或觸發器變更 |
| CC3 (i) | ①`input_manifest`：spawned 子 claim 時，`child_inputs` 取自 integrator stage 宣告的全部 `ChildOutput(n)`，`candidate_input=None`；未 spawn 的 legacy 照舊。②每個名稱推出**相同**的 `Producer::Stage`（以 `producers.contains` 去重）；部分就緒 → `WaitChildren(未就緒者)`。③「只派一次」＝每輪一個 ReadyJob；Retry、SemanticRepair、IntegrationRepair 照常。④`insert_candidate` 的 JobOutput 分支寫 N 條 `child_output` 邊，只驗靜態事實 | `next_step.rs`（`:6876` 起）、`write.rs:2827` | `m5_wp16_integrator_single_ready_job_for_all_children`、`m5_wp16_integrator_edges_one_per_child_input`、`write_transitions` 既有邊測試不變、`m5_wp16_harvest_accepts_child_input_superseded_by_newer_child_candidate` | 要改 `plan.rs`／`workflow.rs`（明確不改） |
| CC4 next_step 接線 | ①子 claim 端：等待分支放在 **`:4114` Resync 段之前**；已在 queue 中 → `ClaimNotReady`。②父端：hook 讀 `child_outputs`（保留 Done 分支）。③merge 前守衛放在 `let Some(source_id)`（`:4310`）之後、`:4327` 之前，涵蓋所有 queue 狀態；守衛失敗且已在 queue → `ClaimNotReady`（現行只在 `:4291`、`:4355` 送出）。④適用範圍限於 integrator stage 宣告 `ChildOutput(n)` 的子 claim；ClassifyChildren 與 development 父 claim 帶研究子 claim的情形另訂規則，或回 Blocked。⑤merge 後不設阻擋守衛（交給 CC2 分區級聯） | `next_step.rs` | `m5_wp16_ready_child_does_not_resync_when_target_moves`（授權含 Resync、gate 帶 Base）、`m5_wp16_queued_child_leaves_merge_queue`、`m5_wp16_parent_not_enqueued_until_all_child_outputs_integrated`、`m5_wp16_queued_parent_leaves_queue_when_child_output_changes`、`m5_wp16_rejected_child_still_blocks_parent_child_not_done`；`m5_chd9_*`／`m5_chd13_*` 不變 | M1～M4 推導結果變動 |
| CC5 Core | ①`ClaimNotReady` 照常套用；②AlreadyClosed 視為 Ok（P2）；③級聯 store 錯誤 → 寫 Blocked view 與 doctor，不只 `eprintln`；④doctor「子 claim 長時間等待父整合」**本輪不做**（會需要新的 `DoctorKind` 變體） | `core_loop.rs`（§13.5 第 13 列） | `m5_wp16_parent_merge_and_child_same_tick_closes_both`（daemon、真 Git、同一 tick 順序）、`m5_wp16_child_waiting_parent_has_no_main_agent_question` | 需要新的 DoctorKind |
| CC6 launch／prompt（可延後到 T2，但必須在 §14.6 記錄） | integrator 的子產出 materialize：解析子 candidate ref（或保護中的 job branch），prompt 列出 commit 與 claim | `launch.rs`、`harvest.rs` | `m5_wp16_integrator_launch_resolves_child_candidate_refs`、`m5_wp16_integrator_prompt_lists_child_outputs` | §13.5 沒有追補 |
| CC7 `--spec-input` | `measurement.rs:394`～`:402` 加 `claim.parent.is_some()` → 拒絕；store 提交路徑（`m5.rs(write):175`）同義 | `measurement.rs`、`m5.rs(write)` | `m5_wp16_done_child_is_not_spec_input` | — |
| CC8 F-WF5 | 改寫 r12 第 (3) 段（子 claim 是 `Waiting(ParentIntegration)`，不是 Done）→ integrator → 父的 unit gate、review → ship → 本機 merge → 同交易結案 → 每個子 claim 一筆 `hold_settle`、一筆 `hold_release`；重跑檢查點不再寫入；反例三則（子 claim 先 reject、CLI 放寬子授權、只整合一個子產出） | `workflow_samples_tests.rs`、`core_loop.rs` 檔尾 mod 行 | `s9_multi_producer_integrate_daemon_e2e_core_spawns_children` | — |
| CC9 守護與整包 | F-CHD12 diff 掃描（新白名單）；kill 注入：store 沒有交易內 failpoint（只有 `crates/thala-store/src/connection.rs:513`），改用「級聯 store 錯誤 → 父子都未結案」與 CHD8 式子行程 abort（在結案前後；`ExitStatusExt::signal` 需 `#[cfg(unix)]`），Windows check 必須能編譯；全套測試 | tests | `m5_chd12_m1_to_m4_tests_unchanged_after_next_step_changes`、`m5_wp16_parent_done_cascade_abort_before_after` | 任何 M1～M4 期望值變動 |

---

## 7. 結論（第 7 題）

**方案可行，但必須先修正，不建議照原文交給 builder。** builder 必須額外處理：

1. 子 claim 等待分支必須排在 Resync（`next_step.rs:4114`）之前，`child_output_ready` 與該分支共用同一個 pure fn（P0-A）。
2. merge 後的級聯不得回滾父 claim。已整合者 → Done，其他未結案者 → reject 級聯。store 錯誤要可見，不能只 `eprintln`（P0-B／C）。
3. 子 claim 的 closing 操作規則：就緒前只允許、也只要求 CreateCandidateRef；plan 要求其他種類 → Blocked（P0-D）。
4. 就緒必須包含「不在 merge queue」；子 claim 先送 `ClaimNotReady`（P0-F）。
5. production integrator 的子產出 materialize（launch／prompt）要補，或明確延後並在 §14.6 記錄；(i) 以 spawn 列為閘門，不以 N≥2（P0-E）。
6. edges 再驗排除 `selection`，lineage 只有一個權威；JobOutput 的邊只驗靜態事實；cleanup refs 納入 `child_inputs`。
7. `ScheduledProducer` 沿用 `Waiting`；projection 文字；降版相容記入 §14.6。
8. F-CHD12 白名單、§13.5 新列（`job.rs` 77 處 literal 等）、§11.2 第 9(a) 點與 F-WF5 列的措詞。
9. `--spec-input` 根 claim 規則是**新增**，不是「維持既有」。
10. (c′) 與「parent 取用未結案子 claim 的產出」要先取得 owner 確認（計畫 §7.4、§5.4）。若不接受，只能退回 (b1) 的 reject 級聯；(b1) 同樣需要第 1～6 點的修正。
