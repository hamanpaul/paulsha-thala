# m5-workflow-samples-children r12 雲端報告（WP16-11：F-WF5）

結論：**停工（CLOUD_RESULT stopped）**。F-WF5 端到端在 §11.2 第 8 點的停工條件處轉紅：非 `SatisfyUntilDone` 子 claim 要以 done 結案，仍須 `FormShipCandidate`／`Merge`，而子授權不含這兩項（不得放寬）。依任務指示，wt 分支未提交、未推送；本分支 `m5-cloud-report/m5-workflow-samples-children-r12` 帶著尚未提交的程式改動與本報告。

- 起點：`wt/m5-core/m5-workflow-samples-children` 的 HEAD 是 `74664095ae8f9c254309eac71d283c5e07b6e80e`（已核對）。
- 執行身分：以 root 建立非 root 使用者 `builder`，toolchain 複製一份到該使用者的家目錄，CARGO_HOME 用它自己的目錄，repo chown 給它；所有 cargo 命令都用 `runuser -u builder` 執行。
- Windows：已安裝 `gcc-mingw-w64-x86-64`，Windows gate 有實際執行。

## 做了什麼

改了兩個檔案，都在本任務列出的範圍內：

1. 新增 `crates/thala-daemon/tests/m5_wp16/workflow_samples_tests.rs`，內含 F-WF5 `s9_multi_producer_integrate_daemon_e2e_core_spawns_children`。
2. `crates/thala-daemon/src/core_loop.rs` 檔尾只加 `#[cfg(test)] #[path = "../tests/m5_wp16/workflow_samples_tests.rs"] mod m5_wp16_workflow_tests;`。

沒有改產品程式、出貨的 workflow fixture、`workflow.rs` 或既有測試，也沒有新增 changelog。

### 測試資料

全部在測試內自建：

- **父 claim `P`**：workflow 的 kind 是 `multi_producer_integrate`。
  - `children` 宣告 `p1`、`p2`，`integrator=build`；`build` stage 的 inputs 是 `ChildOutput(p1)`、`ChildOutput(p2)`。
  - plan 把 `AC-p1`／`AC-p2` 對到 `AcceptanceProducer::ChildClaim`。
  - 授權照 m5-owner-57 的 coverage research 範本：allowance 為 `{p1,p2}`、每子 30、合計 90、`max_children` 4；父 claim-scope budget 100。
  - lane：先以 `install_measurement_freeze` 安裝 active 凍結，再用 `open_measurement_lane(Coverage)` 建 lane。比照提交交易，先寫 `claim_lanes`、再寫 `claim_clock`。
  - 父 claim 不預先佔 merge queue。
- **子 workflow**：kind 是 `CrossValidation`（非 SatisfyUntilDone），兩個 workflow 都經 `write::insert_workflow` 註冊。
- **spec_template**：Spec JSON 加上 `{parent_claim}`／`{child_name}`；子 spec 只有一條 `AC-1`（MachineGate `unit`）。

### 流程

以 production `run_tick` 推進，每輪先跑 `m5_hold_checkpoint`，用的是真 Git repo 與 in-memory store。fake harness 的產出經 store 的 `begin_launch`／`launch_job`／`harvest_job_result_with_usage` 收取。

### 綠到哪一步

前半全部通過：

- Core 在一次 tick 內自動建立 `P~p1`、`P~p2`。主 agent 沒有提交任何子 claim，也沒有 `ApproveChildClaim` 提問。
- 兩筆 `ChildClaimAuthorized` 的 origin 都是 `core`，兩筆 spawn 列。
- 兩筆 hold 各 30；父 remaining 等於 100−60−父 job reserve。
- 子 claim 與父同一 lane；子授權 `authorization_within` 父，且不含 FormShipCandidate／Merge／CreatePullRequest／CloseIssue。
- 兩個子 claim 各走完 planner（plan 經 Core `resume_planner_adoptions` 採納）→ builder（Git candidate）→ unit gate。
- 子 claim 未結案時，hold 不結算。

### 紅在哪一步

第 (3) 段「子 claim 以 done 結案」的實際輸出：

```
§11.2 第 8 點：子 claim 未以 done 結案，結案路徑仍需 FormShipCandidate／Merge，而子授權不含（不得放寬，記 §14.6 交編排者裁決）：
[(P~p1, ["請主 agent 拒絕或調整 git 操作授權：建立 ship candidate"], [RejectOrAdjustAuthorization(FormShipCandidate)]),
 (P~p2, ["等待 merge queue 輪次"], [])]
```

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo fmt --check`（`--all`） | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo test -p thala-daemon s9_multi_producer_integrate` | **失敗（預期的停工紅）**，見上 |
| `cargo test -p thala-daemon --lib` | 545 通過、2 失敗、1 ignored。失敗之一是本 fixture（停工紅）；另一是 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：環境缺 `rsync`（`sync-skills.sh: line 43: rsync: command not found`），與本改動無關，屬環境因素，未安裝（不在允許的 apt 範圍） |
| `cargo test -p thala-domain`／`-p thala-store`／`-p thala-git -p thala-testkit -p thala-init`（`--no-fail-fast`） | 全部通過（30／35／15 個測試二進位，0 失敗） |
| `cargo test -p thala-daemon --test '*' --no-fail-fast`（不含 test-support） | 82 個二進位都跑完，只有 `m5_pi_vertex` 的 3 個測試失敗。原因：測試以 `PATH=/usr/bin:/bin` 找 `node`，本環境的 node 在 `/opt/node22/bin`，屬環境因素 |
| `cargo test -p thala-daemon --features test-support --no-fail-fast` | **未跑完**（585 秒上限內跑了 53／82 個二進位）。失敗（各重跑一次仍可重現）：`m5_pi_vertex` 3 個（同上，缺 node）；`crash::s11_7_crash_after_spawn_adopts_running_wrapper`、`crash::s11_7_crash_after_runtime_json_before_sqlite`（wrapper 判成 `ForeignProcess` 而非 `Alive`，疑容器／`runuser` 下的程序身分判定）；`m4_merge::e0_development_claim_reaches_done_via_local_merge_with_daemon`（daemon error：缺少目標分支 snapshot：repo/main）。本改動只加 `#[cfg(test)]` 的 lib 內模組，整合測試二進位不會編進去，與 base 是相同程式，因此這些失敗與本改動無關，請編排者本機以非 root 重跑確認 |
| `scripts/gates.sh . domain-deps` | 通過（ALL_GATES_OK） |
| 磁碟 | test-support 建置途中用完 session 磁碟額度。已刪除 Windows target、incremental 快取，以及已跑完的測試可執行檔（皆為可重建產物），之後重建 |

## spec_gaps

1. **§11.2 第 8 點（停工條件）：非 SatisfyUntilDone 子 claim 的結案需要 Merge。**
   - done 只有一條路：`next_step.rs:3988` 的 `Producer::Close` 只在 merge reconciliation 為 Done 時產生，`DoneRecord` 也必填 `merge_operation`／`merge_commit`。
   - `derive_child_authorization`（`child_claim.rs:126`）去掉了 FormShipCandidate 與 Merge。
   - 實測結果：queue 首位的子 claim 得到 `AskMainAgent(RejectOrAdjustAuthorization(FormShipCandidate))`（`next_step.rs:5124`），授權有 Merge 時則換成 Merge 那一步。其他子 claim 永遠 `Waiting(MergeQueueTurn)`，因為同一 target 的 queue 首位被卡住。
   - 本包沒有放寬子授權，交編排者記入 §14.6 並裁決，可能方向：子 claim 改用不經 merge 的結案方式，或讓子授權容許 ship。
2. **Blob 降級（m5-owner-16）。** 依指示先試 Blob，有缺口，改用 Git candidate：
   - production builder harvest（`harvest.rs:665`）遇到非 Git identity 一律判 BranchMutation，不收 Blob。
   - Blob 的 surfaces 只有 Content／Spec，Git 類 gate（WorkDiff／Base／Spec）不適用。
   - `form_ship_producer`（`next_step.rs:6853`）需要 `commit_of_candidate`，Blob 是 None，所以沒有 ship、沒有 merge，也就沒有 done。
   - 本 fixture 因此用 Git candidate，請記 §14.6。
3. **integrator 一次只能讀一個子產出。**
   - 做法：在暫時探針中，以 `close_claim` 直接把兩個子 claim 標成 done（繞過 merge，未留在測試中）。
   - domain 推導：對 p1、p2 各產生一個 `build` ReadyJob，同一個 stage、各自只帶一個子 candidate（`InputManifest.candidate_input` 是單值）。
   - Core：`reconcile_pending_ready` 的同 stage 衝突去重（`job.rs:1151`）把兩個都去掉，父的 view 變成 `NoLegalPath`（「目前找不到合法的下一步」）。
   - 結論：「integrator 以 ChildOutput 整合 N 個 producer」在現有契約下推不出可派的 job，需要裁決。
4. **`CandidateOrigin::ChildOutput` 沒有 production 產生路徑。**
   - builder harvest 的 lineage 只會產生 `JobOutput`（`harvest.rs:700 builder_candidate_lineage`）。
   - `write.rs:2833` 的 ChildOutput 驗證（`child_output` edge）只在直接用 store API 寫入時才觸發。
   - 規格寫「integrator 以 CandidateOrigin::ChildOutput 整合」，需要裁決是改 harvest 依 `StageInput::ChildOutput` 標 origin，還是接受 JobOutput＋`chain_input` edge。
5. **非 SatisfyUntilDone／CrossValidation 的父 claim（M1～M4 既有推導，影響 F-WF5 後半）。**
   - 尚無 candidate 時，對到 CurrentCandidate 的 stage（unit-gate、review）就以 `candidate_input=None` 派出 Ready。
   - 對到 ChildClaim 的 AC 只會產生 integrator，不會排 reviewer：reviewer evidence 只涵蓋對到該 review stage 的 Review AC。因此父的 AC-p1／p2 只能用 MachineGate 表達。
6. **子 workflow 的選型。**
   - 只有 SatisfyUntilDone／CrossValidation 會在沒有 candidate 時先派 builder（`next_step.rs:4224`）。MultiProducerIntegrate 等其他 kind 的子 claim 沒有先派 builder 的路徑。
   - 規格沒有指定 research producer 子 workflow 的 kind；本 fixture 用 CrossValidation。
7. **spec_template 佔位符格式定稿（§14.6 待記）。** 依 `child_claim.rs:175 spec_template_valid`，store 的 `spec_from_template` 同義：
   - template 是 Spec JSON 字串。
   - `{parent_claim}`、`{issue}`、`{child_name}` 做純文字替換，值先做 JSON 字串跳脫、不含外層引號，所以佔位符只能出現在 JSON 字串字面裡。
   - issue 為 None 時以空字串替換。
   - 替換後必須能 serde 解析為 `Spec`，且 `Spec::validate` 通過。

## 未完成項目

- F-WF5 後半因第 8 點停工而沒有寫進測試：父 integrator 讀 ChildOutput→父 done、子 candidate ref 保留到父結案（F-GC1 的 WF5 版）、子樹終態後兩筆 hold 結算。
- 參考資料：上述探針中，兩個子 claim 結案後，檢查點正確寫出 `hold_settle 3`／`hold_release 27`（每個子 claim 3 個 job，各 settle 1）。
- 待編排者裁決第 1～4 點後補齊並轉綠。
