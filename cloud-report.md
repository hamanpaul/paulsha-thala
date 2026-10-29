# m5-workflow-samples-children r14 雲端報告（WP16-12：F-WF6 generate/select）

結論：**停工（CLOUD_RESULT stopped）**。F-WF6 `s9_generate_select_daemon_e2e` 在「selection evidence 缺」斷言轉紅。原因是 daemon 缺陷：production harvest 對 selector job 組不出 evidence。修正要改 `crates/thala-daemon/src/harvest.rs`，不在本項授權內。依任務指示，wt 分支未提交、未推送；本分支 `m5-cloud-report/m5-workflow-samples-children-r14` 帶著尚未提交的程式改動與本報告。

- 起點：`wt/m5-core/m5-workflow-samples-children` 的 HEAD 是 `74664095ae8f9c254309eac71d283c5e07b6e80e`（已核對）。
- 執行身分：建立非 root 使用者 `builder`。toolchain 1.96.1 複製到 `/tmp/builder-rustup`，CARGO_HOME 設為 `/tmp/builder-cargo`，CA bundle 複製一份供它讀取，repo chown 給它。所有 cargo 命令都以 `runuser -u builder` 執行。
- Windows：已安裝 `gcc-mingw-w64-x86-64`，兩個 Windows gate 都有實際執行。

## 做了什麼（2 檔，皆在本項授權內）

1. 新增 `crates/thala-daemon/tests/m5_wp16/workflow_samples_tests.rs`。內含 F-WF6 與 helper；helper 參考 r12 改寫，**沒有帶入 F-WF5 測試**。
2. `crates/thala-daemon/src/core_loop.rs` 檔尾只加 `#[cfg(test)] #[path = "../tests/m5_wp16/workflow_samples_tests.rs"] mod m5_wp16_workflow_tests;`。

沒有改：產品碼、出貨的 workflow fixture、`next_step.rs`、既有測試。也沒有新增 changelog。

### 測試設計

**claim 與 workflow**

- workflow 用出貨的 `generate_select.json`，以 `include_str!` 載入，不改。測試斷言它的 identity 屬於 `cli::built_in_workflow_identities()`，也就是 CLI 鎖定 digest 的版本。
- claim 是 coverage lane 的根 claim。lane 的建法同 r12：先安裝 active 凍結，再 `open_measurement_lane`；寫入順序是先 `claim_lanes`、後 `claim_clock`。

**spec**

| 驗收標準 | 類型 | 對到的 stage |
|---|---|---|
| AC-1 | Review，selection 準則 | `select` |
| AC-2 | MachineGate `unit` | `unit-gate` |
| AC-3 | MachineGate `integration` | `integration-gate`（ship 上） |

**plan 與授權**

- plan 的 stage：`gen`（builder，輸入 spec）、`select`（reviewer，輸入只有 spec）、`unit-gate`、`integration-gate`。
- `required_closing_operations` 設為 `{CreateCandidateRef}`，授權也加入 `CreateCandidateRef`，讓每個已接受的 candidate 都以 ref 保留。

**推進方式**

- 以 production `run_tick` 推進，每輪先跑 `m5_hold_checkpoint`，同 r12。
- fake harness 的角色：
  - builder：在 target tip 上提交 Git candidate。
  - gate／reviewer：evidence 依 production `harvest::build_evidence`（含 `evidence_source`、`select_surfaces`）逐項同形重現，不手造 production 產不出的 evidence。
  - 收取：經 store 的 `begin_launch`／`launch_job`／`harvest_job_result_with_usage` 交易。
- 主 agent 經 `write::request_answer` 回答（origin 是 `main_agent_cli`，同 `thala decide`），由 Core 套用。
- 時間上限用 tick 次數：`TICK_LIMIT=30`，不用牆鐘。每個 tick 前後比對進展指紋，涵蓋 job 狀態、candidate、evidence、decision、git 操作結果、ship、candidate ref、回答要求、queue 位置與結案；沒有進展就紅。

**斷言（退化會紅）**

- selector job 的 seed inputs 必須列出 3 個 candidate。
- selector 收取後必須有 selection evidence：subject 是被推薦的 candidate、涵蓋 AC-1、出自 `select` job、accepted。
- CandidateSelected decision：`considered` 是全部 3 個 candidate，origin 是 `main_agent_cli`。
- store 寫出 2 條 selection edge（未選中 → 選中）。
- done 綁定的 ship 以被選中者為 source；FormShipCandidate 與 Merge 都成功；target 只含被選中 candidate 的檔案。
- 結案後 3 個 candidate ref：`candidate_ref_required` 成立、未回收，Git ref 仍指向 CreateCandidateRef 的 source commit。
- 每個 tick 都有進展；在 tick 上限內結案。

### 先紅紀錄（停工的紅）

```
selection evidence 缺：selector job j-83a6dacda03b21a8@1（candidate_input=None、seed_inputs=3 個）收取後沒有以被推薦 candidate 為 subject、涵蓋 AC-1 的 accepted reviewer evidence；production `harvest::evidence_source` 只取 candidate／ship candidate 輸入，selector 兩者皆無 → `build_evidence` 回 None：[]
```

前半已通過：

- Core 依序派出 3 個 `gen` job，3 個 Git candidate 都被接受，也都建立了 candidate ref。
- 之後派出 `select`，`seed_inputs` 恰為 3 個 candidate 的 BuildId。

### 暫時探針（都已移除，未留在測試中）

1. **production 形狀、拿掉上述斷言**：之後每個 tick 都重派一個新的 `select` job（第 4～30 tick 全是「啟動 job select」），永遠不會問主 agent 選擇，30 tick 內不結案。production 在這裡會無界重試並耗用 budget。
2. **以修正後 `evidence_source` 應產出的 evidence 代入**（subject 是被推薦的 seed candidate，criteria 是 AC-1，其餘欄位同 production）：整條路徑全綠，第 14 tick 結案，上面列的斷言全部通過。各 tick：

   | tick | 動作 |
   |---|---|
   | 1～3 | gen |
   | 4 | select |
   | 5～6 | 主 agent 選擇 candidate（答覆在第 6 tick 由 Core 套用） |
   | 7 | unit gate |
   | 8 | 等待 merge queue 輪次 |
   | 9 | 建立 ship |
   | 10 | integration gate |
   | 11～12 | final approval |
   | 13～14 | merge → done |

   結論：本 fixture 的其餘部分已就緒，`harvest.rs` 修好後應該就能轉綠。
3. **integration gate 迴圈**：探針 2 起初卡在每個 tick 重派 integration gate，原因見 spec_gaps 第 2 點。測試因此改為讓 fixture 的 integration gate 宣告 `{IntegrationTree, Base}`。這是 gate 定義資料，不是產品碼。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo fmt --all --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-daemon s9_generate_select` | **失敗（停工紅）**，見上 |
| `cargo test -p thala-daemon --lib` | 545 通過、2 失敗、1 ignored。失敗之一是本 fixture（停工紅）。另一是 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：環境缺 `rsync`（`sync-skills.sh: line 43: rsync: command not found`），與本改動無關，同 r12，屬環境因素 |
| `scripts/gates.sh . domain-deps` | 通過（ALL_GATES_OK） |

依編排者補充的驗收範圍，以下兩項**沒有跑**，由編排者本機以非 root 重跑：

- 整包 `cargo test --workspace`
- `cargo test -p thala-daemon --features test-support --no-fail-fast`

說明：本改動只加 `#[cfg(test)]` 的 lib 內模組，整合測試二進位不會編進去。

## spec_gaps

1. **（停工原因）`harvest.rs` 對 selector job 組不出 evidence。**
   - 規格：M2 §6.4 kind 4 規定 selector 的 evidence subject 是被推薦的 candidate，`seed_inputs` 列出全部 accepted candidate。domain 的 `evidence_admissible`（`evidence.rs:236` 一帶）也已允許「Reviewer、無 candidate／ship 輸入、subject 在 seed_inputs 內」。
   - 現況：production `harvest::evidence_source`（`harvest.rs:1504`）只看 `ship_candidate_input`／`candidate_input`。selector 兩者皆無，`build_evidence` 因此回 None。
   - 後果：GenerateSelect 在 production 永遠沒有 selection evidence，Core 每個 tick 重派 `select`，永遠不會走到 `SelectCandidate`。
   - 修正需要：
     - 定義 selector 輸出的推薦欄位，例如 payload 的 `recommended: CandidateId`，且必須在 seed_inputs 之內，否則判 OutputInvalid。
     - 在 `evidence_source`／`build_evidence` 加上 seed_inputs 分支。
   - 可能需要新的輸出契約，交編排者裁決並指派（不在 WP16 授權內）。
2. **ship gate 的 evidence 面。**
   - `integration_evidence_applicability`（`ship_candidate.rs:734`）要求 evidence 同時帶 IntegrationTree 與 Base。production `build_evidence` 只記 gate 宣告的 `evidence_surfaces`。
   - testkit 的 integration gate 只宣告 IntegrationTree；`m5_wp7` 的 `harvest_ship_gate` 以手加 Base 繞過，與 production 不同形。
   - 後果：ship gate 若沒有宣告 Base，production 會無界重派 integration gate。
   - 需裁決：在 gate 定義驗證中拒絕「只宣告 IntegrationTree 的 ship gate」，或讓 `build_evidence` 對 ShipCandidate subject 一律帶 Base。
3. **F-WF9（pairwise，下一子任務）預期同樣卡住（未實測）。**
   - comparison job 的 subject 是 `CandidatePair`、verdict 是 `Preferred`。
   - `evidence_source` 對它同樣回 None，`build_evidence` 的 reviewer 分支也只會產生 Pass／Fail。
   - 建議與第 1 點一起裁決。
4. **`decision_for_answer` 的 selection_evidence 在 GenerateSelect 下恆為空。**
   - `decision.rs` 的 SelectCandidate 只收 `CandidatePair`／`Preferred` evidence。M2 規格寫「selection_evidence 為 selector reviewer 的 evidence（可空）」。
   - 不影響推導，但稽核時 decision 不會引用 selector evidence。只記錄，不擋。
5. **candidate ref 回收沒有 daemon 路徑。**
   - Core 執行 RecycleCandidateRef 時回 `Ok(None)`（`core_loop.rs:2828`）；daemon 沒有任何地方呼叫 `store::recycle_candidate_ref`；M4 起只盤點、不回收（`disk.rs` I4）。
   - 因此「未選中 ref 依引用保留」在 daemon 端只能斷言「結案後仍登記、Git ref 仍在」；`candidate_ref_recyclable` 的 ReferencedByEvidence 分支沒有 daemon 路徑可測。
6. **candidate ref 的建立依賴 plan 與授權設定。**
   - 需要 `required_closing_operations ∋ CreateCandidateRef`，且授權含 `CreateCandidateRef`。
   - 出貨的授權範本是否預設帶這兩項，未見規格明定。只記錄。

## 未完成項目

- F-WF6 停在第 1 點，wt 分支未提交。
- `harvest.rs` 修正指派並合併後，本測試不需改動 production 形狀的 helper 以外的部分。helper `production_evidence` 屆時要同步加上 seed_inputs 分支，以對齊新的 production 形狀；之後重跑 `cargo test -p thala-daemon s9_generate_select`，預期轉綠。
