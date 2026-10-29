# m5-spec-writeback r6 雲端報告（CC0：WP16 子 claim 結案與多子輸入的規格與契約追補，m5-owner-64）

結論：**完成並已推送**。`wt/m5-core/m5-spec-writeback` 新 commit `f0dab7fd98d9fcd25d011c153c35ecc9b3e5ccf4`（父 `0698ef4`），只改 `docs/m5-spec.md`（+175／−22）。

- 起點：`git rev-parse HEAD` ＝ `0698ef46f7d813165a4938d3bc3c479fd8f12b5b`（已核對）。
- 執行身分：cargo 全部以非 root 使用者 `builder` 執行。toolchain 1.96.1 複製到 `/tmp/builder-rustup`，`CARGO_HOME=/tmp/builder-cargo`，CA bundle 另複製一份給它讀，repo 暫時 chown 給它；驗收後 chown 回 root 再提交。
- Windows：已安裝 `gcc-mingw-w64-x86-64`，三項 Windows 檢查都有實際執行。
- 參考資料（唯讀）：`origin/m5-cloud-analysis/wp16-child-close:analysis.md`、`origin/m5-cloud-analysis/wp16-child-close-adv:adversarial.md`（§6 CC0 列），以及 `origin/m5-cloud-report/m5-workflow-samples-children-r12:cloud-report.md`。
- 程式核對：WP16 工作分支 `74664095` 以 `0698ef4` 為基底，只多出 `next_step.rs`、`core_loop.rs` 與 WP16 測試的變更。規格新引用的行號都以 `74664095` 重新 grep 核對，與對抗審查一致。

## 做了什麼（照對抗審查 §6 CC0 列逐點寫入）

1. **§4.3a code block**：宣告下列 additive 項目。
   - 欄位：`ClaimFacts.spawn_record`、`ClaimFacts.child_outputs`、`InputManifest.child_inputs`。
   - 變體：`WaitingCondition::ParentIntegration`、`Producer::WaitParentIntegration`、`AuthorizedProducer::WaitParentIntegration`；註明 `ScheduledProducer` 不加變體（轉成既有 `Waiting`）。
   - 純函式：`child_claim::child_output_ready`、`child_claim::child_output_integrated`。
   - store 掛點：`write/m5.rs::cascade_parent_done_tx`（`pub(super)`）。
   - 不新增 pub 型別，`EXACT_WHITELIST` 不變。
2. **§1.3**：修正「`Producer` 只加 `CreateChild`」。
3. **§11.2**：
   - 改寫第 3 點（(c′) 與 (d7) 子授權寫入守衛）、第 5a 點（更正 fail-open）。
   - 改寫第 6 點：父 done 的分區級聯——已整合 → Done，其他未結案 → reject `parent_closed`，不回滾父。
   - 改寫第 8 點：裁決前的實際行為、Blob 降級、子 claim 等待分支在 Resync 之前、spawned 子 claim 永不進 queue、closing 操作規則、父端取用、父 merge 前守衛、子產出 materialize、計畫解讀。
   - 改寫第 9 點 (a)：由 `CandidateOrigin::ChildOutput` 改為 `JobOutput`＋`child_output` 邊。
   - 第 10 點新增「`--spec-input` 只收根 claim」。
4. **§12**：
   - F-WF5 改寫（改寫 r12 第 (3) 段，不是延伸）。
   - F-CHD12 白名單加 `child_inputs`／`spawn_record`／`child_outputs`。
   - 新增 F-CHD20～F-CHD44，共 25 個具名 fixture，涵蓋對抗審查 §6 表 CC1～CC9 的全部具名測試。
   - F-WF8 加前置；§12.1、§12.3 的對照列同步更新。
5. **§13.4**：新增五個掛點——父 done 級聯、子 claim 等待分支（Resync 之前）、父 merge 前守衛、(d7)、子產出 materialize。
6. **§13.5**：新增第 29～38 列，並追加第 3、13 列。新列涵蓋：
   - domain：`next_step.rs` 各處、`facts.rs`、`projection.rs`、`job.rs`＋約 77 處機械 literal、`measurement.rs`；
   - store：`facts.rs` 的 loader 與 cleanup refs、`write.rs` 的邊／Done 掛點／授權守衛、`write/m5.rs`；
   - testkit 三檔；
   - daemon：`launch.rs`／`harvest.rs`。
7. **其他章節**：
   - §0.4 新增 C-17（(c′) 與計畫 §7.4／§5.4 的解讀，owner 確認）。
   - §4.15a 新增「WP16 契約追補」節，§4.16 加 r7c 變更。
   - §4.17：I-CH7 加 (d7)，新增 I-CH8、I-CH9。
   - §13.1 加 WP16 例外，§13.2 更新 WP16 列。
   - §14.3e 新增 m5-owner-64 列。
   - §14.6 新增 WP16-01～WP16-13，涵蓋 r12 spec_gap 1～7、降版相容、CC6 延後條件、暫定的 Blocked 表達與 (d7)。
   - §16 第 20 點補充已知限制。
   - 檔頭加 r7c 註記。
8. 既有 owner 裁決編號都保留：機械比對 diff 刪除行中的 m5-owner-N 與 F-ID，全部仍出現在新增行裡。

## 驗收命令結果（皆以非 root `builder` 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all --check` | 通過 |
| `cargo test -p thala-domain --test naming_lint` | 20 passed，0 failed（最終修改後重跑亦同） |
| `cargo test -p thala-domain --no-fail-fast`（本項改動影響的 crate） | 29 個 test binary，769 passed，0 failed |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . domain-deps` | 通過（ALL_GATES_OK） |

**依 4b 沒有跑**：

- `cargo test --workspace`；
- `cargo test -p thala-daemon --features test-support --no-fail-fast`；
- policy_check（需要 PR 上下文）。

本項只改文件，程式沒有變動；全套測試由編排者本機以非 root 重跑。

## spec_gaps（交編排者）

1. **WP16-07：WP16 工作分支有兩個未宣告的變體。** `74664095` 已加入 `AuthorizedProducer::CreateChildClaim` 與 `ScheduledProducer::CreateChildClaim`（`next_step.rs:2036`、`:2048`），作為 §13.5 第 5 列轉換的載體，但 §4.3a 與 §1.3 沒有宣告。本次只記錄、不自行追認；naming lint 不檢查變體，不影響 lint 結果。
2. **WP16-09：子 claim 沒有合法結案路徑時，暫定用既有的 `Blocked(NoLegalPath{ResourcePolicy})`。** 情形包括：
   - plan 要求 `CreateCandidateRef` 以外的 closing 操作；
   - Git candidate，但 plan 不要求、或子授權不含 `CreateCandidateRef`；
   - 父 plan 沒有任何 integrator 宣告 `ChildOutput`（例如 `ClassifyChildren`、development 父 claim 底下的研究子 claim）。

   這個選擇是我為避免 builder 停工而暫定的，請確認或另訂規則。
3. **cascade 錯誤的可見性。** Core 比照 `persist_planner_adoption_failure_view` 寫 fail-closed view，不新增 `DoctorKind`。「子 claim 長時間等待父整合」的 doctor 本輪不做（WP16-13），列為已知限制。
4. **規格措詞與程式不符（已依程式更正）。**
   - §11.2 第 8 點原寫「子授權缺 Merge 時以 `AuthorizationInsufficient` 阻擋」，實際是 `Ask(RejectOrAdjustAuthorization)`，只有 Resync 例外。
   - §11.2 第 5a 點的不變式對 CLI 直接改子授權是 fail-open，改由 (d7) 守衛補上。
5. **`m5_chd13_spawned_child_keeps_wait_and_child_output` 的期望會改變。** 這是 WP16 自有、尚未合併的測試；spawned＋Done 分支的期望隨 (i) 改為 `child_inputs`。已在 F-CHD12 註明不屬 M1～M4 期望，請編排者確認。
6. **CC6 的時程。** §13.5 第 38 列已授權本輪做 launch／prompt 的子產出 materialize；若拆到後續子任務，必須在 F-WF8 之前合併（WP16-11）。

## 未完成項目

無。本項只改規格；程式行為由後續 WP16 子任務（CC1～CC9）實作。
