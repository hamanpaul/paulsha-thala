# m5-workflow-samples-children r20 雲端報告（子任務 6/15：CC1 domain，m5-owner-64 (c′)／(i)）

- 基準 HEAD：`ad9c734b81a0b13f3954b838e3b55273f5b01c0b`（核對相符）
- 新 commit：`5857d14`（已推 `wt/m5-core/m5-workflow-samples-children`，單一 commit）
- 前置確認：`docs/m5-spec.md` §4.3a 已有 CC0 追補的全部名稱宣告（`ClaimFacts.spawn_record`／`child_outputs`、`InputManifest.child_inputs`、`WaitingCondition::ParentIntegration`、`Producer`／`AuthorizedProducer::WaitParentIntegration`、`child_output_ready`、`child_output_integrated`）；沒有新增 pub 型別。

## 做了什麼

1. `thala-domain/src/facts.rs`：`ClaimFacts` 加 `spawn_record: Option<ChildClaimSpawnRecord>`、`child_outputs: BTreeMap<ClaimId, CandidateId>`（serde default＋skip）；既有 literal 機械補欄位（domain 測試 literal、testkit `builders.rs`、store loader `facts.rs` 先填 None／空，CC2 再填值）。
2. `thala-domain/src/job.rs`：`InputManifest` 加 `child_inputs: BTreeMap<ChildName, CandidateId>`（serde default＋skip）；73 處既有 literal（43 檔）機械補 `child_inputs`，任何既有斷言、測試名不改。
3. `thala-domain/src/next_step.rs`：`WaitingCondition::ParentIntegration(ClaimId)`、`Producer::WaitParentIntegration(ClaimId)`、`AuthorizedProducer::WaitParentIntegration(ClaimId)`；`apply_authorization` 原樣轉換、`schedule_resources` 轉成既有 `ScheduledProducer::Waiting(ParentIntegration)`（`ScheduledProducer` 不加變體）。目前沒有任何地方產生這個 producer（等待分支屬 CC4）。另把既有 private `criteria_all_satisfied`、`successful_closing_operations` 改成 `pub(crate)`，讓 `child_claim.rs` 與 merge 後 Close 共用同一份判定（見 spec_gaps 2）。
4. `thala-domain/src/projection.rs`：`action_label` 加「等待父 claim 整合」。
5. `thala-domain/src/child_claim.rs`：
   - `child_output_ready`：依序檢查 spawn_record 為 Some、definitions ok、驗收標準全滿足（`criteria_all_satisfied`，與 Close 同一判定）、current source＝最新已採信 candidate、沒有 current 的 Ready／Launched job、沒有未對帳的 git 操作、不在 merge queue、required_closing_operations ⊆ {CreateCandidateRef} 且都已在 c 上成功；Git candidate 另須 plan 要求、有效授權含 CreateCandidateRef，並有 live ref。
   - `child_output_integrated`：只走 JobOutput（`candidate_input`＋`child_inputs`）、Resync／ConflictResolution／Archive 的 `from`、legacy ChildOutput 的 terminal candidate；遇 Imported 停止；不走 selection，也不讀 `lineage.parent`。
6. 測試（`thala-domain/tests/m5_wp16_child_claims.rs` 檔尾）：F-CHD20～F-CHD25 的六個具名測試。

## 先紅後綠紀錄

- 先加型別與 stub（`child_output_ready` 回 None、`child_output_integrated` 回 false），再寫測試：
  - F-CHD20、F-CHD21、F-CHD22 在 stub 下都是 `left: None, right: Some(CandidateId(..))` 失敗。夾具自證斷言（同一 facts 的推導走到 `Waiting(MergeQueueTurn)`）先通過。
  - F-CHD23 在 `child_output_integrated(&parent, from, &output)` 斷言失敗。
- F-CHD24、F-CHD25 的型別已先加，所以改用退化檢查：拿掉 `child_inputs`／`spawn_record` 的 `skip_serializing_if` 後，F-CHD24 因 JSON 多出 `"child_inputs":{}` 與 golden 不符而失敗，F-CHD25 也失敗；之後已還原。
- F-CHD24 的 golden digest（`f1a1baf6…a322`）以 Python sha256 依追補前欄位集合獨立算出，不是用新程式自己產生。
- 實作後做 18 項單點退化檢查（逐一拿掉每個條件或走訪分支）。第一輪有 2 項沒被抓到：「current source≠最新」與「closing 操作不屬子集」，因為都被「已在 c 上成功」這條先擋掉。已補強對應的破壞案例：較新的 candidate 也有成功的 ref；Archive 也已成功。第二輪 18 項全部被抓到。

## 驗收命令結果（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | rc=0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | rc=0 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | rc=0（已裝 gcc-mingw-w64-x86-64） |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | rc=0 |
| domain-deps（gates.sh 的 `check_domain_deps`） | 通過 |
| `cargo test -p thala-domain` | 30 個 suite，788 passed／0 failed（含 `m5_wp16_child_claims` 19／19、naming_lint、purity_lint） |
| `cargo test -p thala-testkit` | 112 passed／0 failed |
| `cargo test -p thala-store --no-fail-fast` | 35 個 suite，518 passed／0 failed |
| `cargo test -p thala-daemon --lib` | 558 passed／1 failed：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`，原因是容器沒有 `rsync`（`sync-skills.sh: line 43: rsync: command not found`），屬環境因素；檔案未改；依規定不另行 apt 安裝 |
| `cargo test -p thala-daemon --features test-support --lib` | 604 passed／3 failed：上面的 rsync 1 項；另 2 項 discovery 測試（`linux_c5_fake_harness_rollout_is_thread_bound_and_fail_closed`、`linux_discovery_timeout_bounds_pipe_readers_after_parent_exits`）是因為只跑 `--lib` 不會建 `thala-fake-harness` bin；`cargo build --bins` 後重跑兩項皆通過 |
| `cargo test -p thala-daemon --lib -- m5_wp16` | 27 passed／0 failed |

未跑（依 4b 不必）：整包 `cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`、daemon 各 integration test target（只有機械補欄位，已由 all-targets clippy 與 Windows check 編譯驗證）。

環境說明：
- 以 root 建立 builder 使用者，toolchain 複製到暫存目錄，`CARGO_HOME` 放在 /tmp。
- 第一次帶 debuginfo 的全 workspace test-support 建置讓 target 長到 28G，用完磁碟配額。之後一律以 `CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`、`CARGO_INCREMENTAL=0` 建置。這只影響產物大小，不改程式語意。

## spec_gaps

1. **「驗收標準全滿足」的解讀**：實作沿用既有 `criteria_all_satisfied`（merge 後推 Close 用的同一判定），所以 `GitSnapshot` 類驗收標準不列入。理由：一般 claim 結案也不等這類標準；若列入，子 claim 會停在等待父整合、卻永遠不就緒。若編排者要求 GitSnapshot 也必須滿足，只需改一處。請裁決。
2. **next_step.rs 的兩處 visibility 變更**：`criteria_all_satisfied`、`successful_closing_operations` 由 private 改為 `pub(crate)`，沒有新增 pub API。目的是讓就緒判定、Close 與日後 DoneRecord 的 closing_operations 共用同一份判定。這兩處不在 §13.5 第 29 列逐處清單內，請 WP19 補登。CC2 的 store 級聯若要在 store 取「子 claim 在 c 上成功的 closing 操作」，需要 domain 提供 pub 入口（現為 pub(crate)），屆時要追補契約。
3. **授權版本**：「子授權含 CreateCandidateRef」取有效授權。規則同 `derive_next_step`：latest_authorization 版本較新且內容已載入時用 latest。規格沒寫明取哪一版。
4. **F-CHD21／F-CHD22 的跨包半邊**：F-CHD21「父的 `child_outputs` 不含它」屬 CC2 store loader；F-CHD22「子 claim 推導 `Blocked(NoLegalPath)`」屬 CC4 next_step 接線。本項只交 domain 半邊，測試內已註明，後續子任務需延伸同名測試。
5. **子 plan 含整合驗收標準**：例如 testkit 的 AC-3，需要 ship candidate 的 IntegrationTree gate。這種情況下 `child_output_ready` 必為 None。§11.2 第 8 點只規定 closing 操作不符時推 `Blocked(NoLegalPath)`，沒涵蓋這種情況。CC4 需決定是否同樣阻擋，以免子 claim 無告警地一直等待。
6. **機械 literal 寫法**：§13.5 第 32 列寫 `child_inputs: BTreeMap::new()`。其中 15 處 literal 原本就寫 `seed_inputs: Default::default()`，部分檔案也沒有匯入 `BTreeMap`，所以比照同一 literal 寫成 `child_inputs: Default::default()`，語意相同。另外 store 的 `facts.rs` loader 先機械補 `spawn_record: None`、`child_outputs: BTreeMap::new()`（第 33 列，CC2 填值）。

## 未完成／後續

- CC2～CC9（store loader 與級聯、(i) 邊、next_step 接線、Core、launch、`--spec-input`、F-WF5、F-CHD12 掃描）依編排者分派另做。
- 沒有新增 changelog（依 §13.1 第 5 點）。
