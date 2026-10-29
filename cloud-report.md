# m5-workflow-samples-children r18 雲端報告（WP16-12：F-WF6 generate/select）

結論：**成功**。wt 分支已推送新 commit `6c029a7c5c6e7e052ae4ed6dc2c65f9264233ac3`（父 commit 為 `d7c9f21`，起點 HEAD 已核對）。

## 執行環境

- 執行身分：非 root 使用者 `builder`。
  - toolchain 1.96.1 複製到 `/tmp/builder-rustup`。
  - `CARGO_HOME=/tmp/builder-cargo`，CA bundle 另複製一份給 builder 讀。
  - repo 暫時 chown 給 builder；提交前已 chown 回 root。
- apt 安裝：
  - `gcc-mingw-w64-x86-64`：兩個 Windows gate 都有實際執行。
  - `rsync`：**超出第 4 點的安裝範圍**，在此揭露。用途是讓 `skills::periodic_scan_tests` 能在雲端跑起來（r14 曾因缺 rsync 失敗）。沒有改任何程式碼或測試。

## 做了什麼（2 檔，皆在授權內）

1. 新增 `crates/thala-daemon/tests/m5_wp16/workflow_samples_tests.rs`。以 r14 報告分支的版本為起點，沒有帶入 F-WF5。
2. `crates/thala-daemon/src/core_loop.rs` 檔尾只加 `#[cfg(test)] #[path = ...] mod m5_wp16_workflow_tests;`。

### 相對 r14 的改動

**helper**

- 刪除手抄的 `production_evidence`。
- 改由 production `crate::harvest::build_evidence`（已是 `pub(crate)`）組 evidence。
  - 新增 `launch_record`：local gate 模型的 job 用 plan 釘住的 `LaunchKind::Gate`（同 `launch::gate_launch_kind`），其餘用 `Harness`。
  - `harvest()` 在 `launch_job` 後重讀 facts，用同一份 `JobResult` 組 evidence 並寫入收取交易，再回傳該 evidence。
  - 測試因此不再手造任何 evidence。
- selector 的 payload 依 GS1 契約帶 `recommended`（seed inputs 內的 candidate id）。

**fixture**

- 移除 integration gate 手加 Base 的段落。ship gate 的 Base 面改由 production 依 GS2 補上。

**新增的退化防線**

- `gen` 恰派 3 次，`select`、`unit-gate`、`integration-gate` 各恰派 1 次。重派 selector 或 ship gate 就會紅。
- builder 的收取不產 evidence。

## 先紅後綠

- **先紅**：先以 r14 原版（舊 helper 形狀）實跑 `s9_generate_select_daemon_e2e`，在「selection evidence 缺」斷言轉紅（訊息同 r14 報告）。
- **轉綠**：helper 改為呼叫 production 後轉綠，1 passed。

## 驗收命令（全部以 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-daemon s9_generate_select` | 通過（lib 1 passed，其餘 test target 0 個符合、全 ok） |
| `cargo test -p thala-daemon --lib` | 558 passed、0 failed、1 ignored（既有的 ignore） |
| `scripts/gates.sh . domain-deps` | ALL_GATES_OK |

依 4b，以下沒有跑，由編排者本機重跑：

- `cargo test --workspace`
- `cargo test -p thala-daemon --features test-support --no-fail-fast`

本改動只加 `#[cfg(test)]` 的 lib 內模組，整合測試二進位不受影響。

## spec_gaps

r14 的第 1、2 點已由 GS1／GS2 解決。以下仍成立，只記錄、不擋本項：

1. **`decision_for_answer` 的 SelectCandidate 只收 `CandidatePair`／`Preferred` evidence。** GenerateSelect 的 decision 因此不引用 selector evidence（M2 寫「可空」），稽核時看不到這個連結。
2. **candidate ref 回收沒有 daemon 路徑。** RecycleCandidateRef 在 Core 回 `Ok(None)`，daemon 也沒有呼叫 `recycle_candidate_ref`。所以「被引用者保留」只能斷言結案後 ref 仍登記、Git ref 仍在。
3. **candidate ref 的建立依賴設定。** 需要 `required_closing_operations ∋ CreateCandidateRef` 且授權含 `CreateCandidateRef`；出貨授權範本是否預設帶這兩項，規格未明定。
4. **GS1 的 `invalidate_selection_output` 是私有函式。** 本 e2e 只走合法 payload；不合契約時的 OutputInvalid 由 harvest.rs 的單元測試涵蓋。

## 未完成項目

無。F-WF5、F-WF9 屬其他子任務。
