# m5-workflow-samples-children r21 雲端報告（子任務 7/15：CC2 store）

- 基準：`5857d14114967cd8a7f1aec2cb3ccdf416b05f2b`（核對相符）
- 產出 commit：`834cc9961d7e995876c8353d54259e40ed568f63`（已推回 `wt/m5-core/m5-workflow-samples-children`）
- 只改本項列出的四個 store 檔與 store 測試檔 `crates/thala-store/tests/m5_store_api.rs`；未新增 pub 型別／欄位／變體／fn、未動 DDL 與觸發器、未加 changelog。

## 做了什麼（對抗審查 §6 CC2 列）

1. **loader（`facts.rs(store)`、`facts/m5.rs`）**
   - `spawn_record`：`child_claim_spawns WHERE child_claim_id = ?`（只對有 parent 的 claim 查）；`load_child_spawns` 與它共用列解碼（`child_spawn_rows`，parent 改讀列值，輸出不變）。
   - `child_outputs`：對每個未結案、有 spawn 列的子 claim，同一交易以 `load_claim_facts_without_child_outputs` 載入子 facts（深度 1，不遞迴）後呼叫 domain `child_output_ready`。`load_claim_facts_in_transaction` 拆成「不推導 child_outputs 的本體」＋外層填值。新增 helper 皆 `pub(crate)`。
2. **cleanup refs**：`load_cleanup_candidate_references` 加 `json_each($.child_inputs)` 一支（其他 claim 的 current、未收取 job）；既有兩支 SELECT 不變。
3. **`cascade_parent_done_tx`（`m5.rs(write)`，§4.3a 宣告的簽名）**，由 `close_claim_tx` 的 Done 分支呼叫（`write.rs`）：M5 閘門同 reject 級聯；以 tx 載入父與子 facts；`child_output_ready` 為 Some(c) 且 `child_output_integrated(父, 父 ship 的 source, c)` → `Closure::Done`（ship／merge 借用父的 DoneRecord，closing 操作＝子 claim 在 c 上成功者）；其他未結案者 → 與 reject 級聯共用的單元 `reject_for_parent_closed_tx`（Core `Reject{parent_closed:<P>}` decision 後結案）；已結案者不動；不因分區結果回滾父 Done。
4. **(d7)**：r15 已交付（`write.rs` `insert_authorization_version_tx` → `require_spawned_child_authorization_within_tx`），本輪核對後無需修改；`m5_wp16_child_authorization_widening_is_refused` 綠、narrow 路徑（F-CHD14）綠。

## 測試（先紅後綠）

新增於 `m5_store_api.rs`（夾具：`child_content`／`family`／`integrate`，子 claim 由 spawn 交易建立，其餘以 store 寫入 API 寫入；`parent()` 抽成 `parent_declaring()`，既有期望不變）：

| 測試 | 實作前（紅） | 實作後 |
|---|---|---|
| `m5_wp16_parent_done_closes_integrated_children_same_transaction`（F-CHD26） | `research 缺 spawn_record` | ok |
| `m5_wp16_parent_done_rejects_unintegrated_open_child`（F-CHD27） | `child_output_ready` 回 None（無 spawn_record）；接著 research 未 Done | ok |
| `m5_wp16_parent_done_never_rolls_back_after_merge`（F-CHD28） | 「子 claim 結案失敗必須讓整個父結案交易回滾」（沒有級聯） | ok |
| `m5_wp16_cleanup_protects_child_inputs`（F-CHD30） | worktree 判 `Delete`，預期 `Keep{StillReferenced}` | ok |
| `m5_wp16_child_authorization_widening_is_refused`（F-CHD29，r15） | — | ok |
| `m5_chd14_*`（store 與 domain）、`m5_chd16_*`、`m5_chd7_*` | — | ok |

## 驗收命令（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`（mingw 已安裝） | 通過 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-store`（本項 crate 全部 target） | 全綠（m5_store_api 44 passed） |
| `cargo test -p thala-daemon --lib`（含 m5_wp16 兩個 mod，27 passed） | 558 passed、1 failed、1 ignored |
| `cargo test -p thala-domain --test m5_wp16_child_claims`；`--lib child_claim` | 19、11 passed |

**環境因素（非本項）**：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` 失敗原因為容器沒有 `rsync`（`sync-skills.sh: line 43: rsync: command not found`），未安裝（不在允許的 apt 範圍）。`layout::tests` 的 8 個失敗是 checkout 擁有者 group 與執行者不同（`expected 30033:0`）所致，把 repo 改為 `builder:builder` 後全數通過。

**未執行（依 4b）**：`cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`，由編排者本機以非 root 完整重跑。

## spec_gaps

1. **closing 操作規則有兩份**：Done 分區的 `closing_operations` 在 store 以私有 fn `closing_operations_on` 重現 domain `next_step::successful_closing_operations`（`pub(crate)`，store 不能呼叫）。若要單一權威，需把該 fn 改 pub（§4.3a 未宣告，本輪未做），請編排者裁決是否追補或接受重複。
2. **DoneRecord 指不到父的 ship candidate**（例如捏造的 DoneRecord）時，我讓所有未結案子 claim 走 reject 分區（不回錯、不回滾父），依「不因分區結果回滾」解讀；請確認。
3. **Core 端（CC5）尚未處理**：同一 tick 稍後處理到已被級聯結案的子 claim 時，`close_claim` 仍回「claim 不存在或已結案」錯誤（P2，AlreadyClosed 視為 Ok）；級聯的 store 真錯誤目前仍只在 Core `eprintln`（Blocked view／doctor 可見性）。兩者屬 `core_loop.rs`，不在本項檔案範圍。
4. **store 單元夾具只用 Review 驗收標準**：已採信的 gate evidence 必須經已套用的 job result（C4 觸發器），子 claim 夾具因此只留 AC-2；MachineGate 路徑由 daemon 端到端（CC8 F-WF5）涵蓋。
5. **成本提醒**：任何載入父 facts 的路徑（含寫入交易內的載入）現在都會多載入 N 個未結案子 claim 的 facts（N ≤ max_children）；子 facts 讀取若遇資料錯誤，父的載入也會失敗（fail-closed）。

## 未完成項目

- 無（本項範圍內）。CC3～CC9 依編排者後續派工。

## 雲端環境操作紀錄

建立非 root 使用者 `builder`、`chmod o+x /root`（讓 builder 讀 toolchain）、repo `chown -R builder:builder`、`CARGO_HOME=/tmp/builder-cargo`、`apt-get install gcc-mingw-w64-x86-64`、git `safe.directory`。
