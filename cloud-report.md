# m5-workflow-samples-children r19 雲端報告（WP16-13：F-WF9 pairwise）

結論：**成功**。wt 分支已推送新 commit `ad9c734b81a0b13f3954b838e3b55273f5b01c0b`。它的父 commit 是 `6c029a7`，起點 HEAD 已核對一致。

## 執行環境

- 執行身分：非 root 使用者 `builder`。
  - toolchain 1.96.1 複製到 `/tmp/builder-rustup`。
  - `CARGO_HOME=/tmp/builder-cargo`，CA bundle 另複製一份給 builder 讀。
  - repo 暫時 chown 給 builder，提交前已 chown 回 root。
- apt 只安裝 `gcc-mingw-w64-x86-64`，兩個 Windows gate 都有實際執行。
- 沒有安裝 rsync（不在第 4 點的範圍內），影響見下方驗收表。

## 做了什麼（1 檔，在授權範圍內）

改動檔案是 `crates/thala-daemon/tests/m5_wp16/workflow_samples_tests.rs`。core_loop.rs 檔尾的 mod 宣告 r18 已經有了，本輪沒有改。

### 共用 helper 抽出（不改 F-WF6 行為）

- `target_tip_claim`
- `install_claim`
- `install_freeze` 加上 rc fixture 參數。

F-WF6 重跑仍然是綠的。

### 新增 `s9_pairwise_compare_daemon_e2e`

**fixture**

- workflow 用出貨的 `compare_tournament.json`，沒有修改。
- 預置 3 個已採信的 Git candidate：每個都是 target tip 上的真 commit，並各對應一個已收取的 gen job。

**流程**

1. Core 依 RoundRobin 派出 3 次 comparison，每個 pair 派一次。
2. fake reviewer 依 GS1 輸出 `preferred`。
3. production `build_evidence` 組出 CandidatePair／Preferred evidence。
4. Core 推導出勝出集合 {第 2 個 candidate}，問 SelectCandidate。
5. 被選中的 candidate 走 ship 路徑，到 done 結案。

**斷言**

- SelectCandidate 的 considered，等於測試 oracle 只用 store 內 evidence 重推的結果。
- projection 進度等於 Comparisons{3,3}。
- 同 facts 重推兩次結果相等；重新載入 facts、或把 evidence 反序，結果也相等。
- 結案後重推，仍等於 decision 的 considered。
- store 沒有 round、tournament、standing、bracket、comparison 名稱的表，也沒有 `scope='round'` 的 budget。
- 每個 tick 都有進展，並在 30 tick 內結案。
- 各 stage 的派出次數：gen 只有預置的 3 次，compare 3 次，unit-gate 1 次，integration-gate 1 次。
- target 只含被選中 candidate 的變更。

### 先紅後綠

GS1 已經合併，所以 production 沒有缺口。我用暫時突變驗證斷言會紅，驗完都已還原，`git status` 只剩本檔：

- 突變一：勝出集合改成「有勝場就算」。測試在「勝出集合必須等於由 evidence 推導者」轉紅。
- 突變二：Preferred evidence 一律不計。測試在「Core 不得重派已比較的 pair」轉紅。

自然流程的初版也是紅的，這次實測得到兩個發現：

- 只產生 2 個 candidate（見 spec_gaps 第 1 點）。
- 回答後的下一個 tick，derived view 仍顯示同一個 SelectCandidate。測試已改成只回答一次。

## 驗收命令（全部以 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-daemon s9_pairwise_compare` | 通過：lib 1 passed，其餘 89 個 target 都是 0 個符合，全部 ok |
| `cargo test -p thala-daemon --lib s9_generate_select` | 通過 |
| `cargo test -p thala-daemon --lib` | 558 passed、1 failed、1 ignored（ignored 是既有的） |
| `scripts/gates.sh . domain-deps` | ALL_GATES_OK |

`--lib` 唯一的失敗是 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：

- 錯誤訊息：`sync-skills.sh: line 43: rsync: command not found`。
- 原因是容器缺 rsync，屬環境因素，與本改動無關。r12、r14～r17 都是同一條。

依 4b，以下沒有跑，由編排者本機重跑：

- `cargo test --workspace`
- `cargo test -p thala-daemon --features test-support --no-fail-fast`

## spec_gaps

1. **F-WF9 要求 3 個 candidate，但 Core 只會產生 2 個。**
   - production 的 CompareTournament 段只在 current candidate 少於 2 個時派 gen（`next_step.rs` 的 `candidates.len() < 2`）。domain 測試 `comparison_tournament_generates_candidates_before_selection_with_zero_or_one` 也固定了這個行為。
   - 因此自然流程只有 2 個 candidate、1 個 pair。
   - 本包不得改 next_step.rs，所以 3 個 candidate 由 fixture 預置，gen stage 由 Core 派 0 次。
   - 若要由 Core 產生 3 個，需要裁決 CompareTournament 的產生數量來源（例如在 params 加參數）。
2. **回答要到下一個 tick 才套用。** 套用前的那個 tick，derived view 仍列出已回答的 SelectCandidate。主 agent 可能因此重複回答；store 會接受重複的回答要求。
3. **單一勝者時 decision 不引用任何 pairwise evidence。** CandidateSelected 的 `selection_evidence` 只收兩端都在勝出集合內的 Preferred，所以單一勝者時是空的。M2 規定它「可空」，但稽核時看不到勝出的依據。

## 未完成項目

無。F-WF5 屬另案。
