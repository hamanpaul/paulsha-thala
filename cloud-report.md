# m5-workflow-samples-children r22 雲端報告（子任務 8/15：CC3 多子輸入 (i)）

- 基準：`834cc9961d7e995876c8353d54259e40ed568f63`（核對相符）
- 產出 commit：`23547d1529257ed1a3e6184937fec95c8080c91c`（已推回 `wt/m5-core/m5-workflow-samples-children`）
- 只改本項列出的兩個產品檔（`next_step.rs`、`write.rs`）與兩個本包測試檔；未新增 pub 型別／欄位／變體／fn、未動 `plan.rs`／`workflow.rs`、未動 DDL、未加 changelog。

## 做了什麼（對抗審查 §6 CC3 列）

1. **`input_manifest`（`next_step.rs`）**：`StageInput::ChildOutput(name)` 且名稱集合中有 spawn 列的子 claim 時，`child_inputs`＝integrator stage 宣告的全部 `ChildOutput(n)` → 就緒產出（未結案者取 `child_outputs`，已 Done 者取 terminal candidate），`candidate_input`＝None；無 spawn 列的 legacy 照舊取 terminal candidate。名稱集合：`name` 在宣告中 → 全部宣告；否則只有 `name`（N＝1 也走同一路徑，以 spawn 列為閘門）。
2. **hook（`m5_child_claim_producers_hook`）**：spawned、未被 reject 的子 claim → 宣告的子產出都就緒才推 integrator `Producer::Stage`（input 一律取宣告中的第一個 `ChildOutput`，各名稱推出相同的 producer）；部分就緒 → `WaitChildren(未就緒者)`（reject 不算就緒；尚未建立者以確定性 id 等待）。既有 reject→`ChildNotDone`、`SpawnRecordMissing` 判定與 legacy 分支不變。
3. **去重**：`find_producers_inner` 對「對到有 spawn 列子 claim 的 ChildClaim 驗收標準」以 `producers.contains` 去重 → 每輪一個 integrator ReadyJob；其他 mapping 維持 `extend`（M1～M4 不變）。Retry／SemanticRepair／IntegrationRepair 沿用 `stage_reason_for_facts`，未改。
4. **store（`write.rs` `insert_candidate_with_touched_paths_tx`）**：`edge: Option` 改為 Vec；JobOutput 分支在既有 `chain_input` 之外，以 `json_each($.child_inputs)` 每值寫一條 `child_output` 邊，只驗靜態事實（candidate 存在、屬於有 spawn 列的 `<parent>~<name>`、已採信），不沿用 legacy「最新已採信者」規則；違反 → `InvalidData`、整個交易回滾。legacy `ChildOutput` 分支不變。

## 測試（先紅後綠）

| 測試 | 實作前（紅） | 實作後 |
|---|---|---|
| `m5_wp16_integrator_single_ready_job_for_all_children`（F-CHD31，domain） | 只有 p1 就緒時得 `[Waiting(ChildClaims([parent~p1])), Waiting(ChildClaims([parent~p2]))]`，預期 `[Waiting(ChildClaims([parent~p2]))]` | ok（含：兩者就緒恰一個 ReadyJob 且 `reconcile_pending_ready` 只派一個；Done 分支進 child_inputs；reject 不派；p2 未建立先 CreateChildClaim；N＝1；legacy 兩個 candidate_input job → 派工去重成 NoLegalPath） |
| `m5_chd13_spawned_child_keeps_wait_and_child_output`（期望依 F-CHD12 授權改為 child_inputs） | 得 `candidate_input: Some(research-output), child_inputs: {}` | ok |
| `m5_wp16_integrator_edges_one_per_child_input`（F-CHD32，store） | 邊 `[]`，預期兩條 `child_output` | ok（含不存在／不屬 `<P>~<name>`／無 spawn 列／未採信四則回滾，錯誤訊息含 `child_inputs`） |
| `m5_wp16_harvest_accepts_child_input_superseded_by_newer_child_candidate`（F-CHD33，store） | 邊 `[]` | ok；退化驗證：暫改為「最新已採信者」規則 → harvest 回 `InvalidData("child_inputs research=… 不是 cc33~research（有 spawn 列）已採信的 candidate")`（已還原） |
| `insert_candidate_writes_edges_mechanically`（`write_transitions`，既有） | — | ok（未改） |

## 驗收命令（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings`（mingw 已安裝） | 通過 |
| `cargo clippy -p thala-daemon --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-domain`（全部 target） | 789 passed、0 failed |
| `cargo test -p thala-store`（全部 target） | 524 passed、0 failed |
| `cargo test -p thala-daemon --lib` | 558 passed、1 failed、1 ignored |
| `cargo test -p thala-daemon --features test-support --lib m5_wp16` | 27 passed |
| `cargo test -p thala-daemon --features test-support --test harvest_1302` | 21 passed |

**環境因素（非本項）**：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` 失敗原因為容器沒有 `rsync`（`sync-skills.sh: line 43: rsync: command not found`），與 r21 相同，未安裝。

**未執行（依 4b）**：`cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`（整包），由編排者本機以非 root 完整重跑。

## spec_gaps

1. **非 hook 路徑的 integrator producer**：`AcceptanceProducer::Stage(integrator)`、contract violation 的 SemanticRepair、無 candidate 的 builder 路徑都用 `preferred_stage_input` → `ChildOutput(第一個宣告)`；spawned 子 claim 未全部就緒時，`input_manifest` 只填已就緒者（沒有可用的 `DomainError` 變體能 fail-closed，新增變體不在 §4.3a）。請裁決是否需要 fail-closed，或規定 (i) 的 integrator 只能由 ChildClaim 對應推出。
2. **未宣告的 spawned 子 claim**：integrator stage 沒有宣告 `ChildOutput(name)` 時（例：ClassifyChildren 以 build stage 作 integrator），名稱集合只有 `{name}`；同一父 claim 有兩個以上這種子 claim 時，各推不同綁定的 job，派工時去重成 NoLegalPath（與 legacy 相同）。§11.2 第 8 點只規定子端 Blocked（CC4），父端未另訂規則。
3. **尚未建立的宣告子名稱**：`WaitChildren` 以確定性 id `<P>~<name>` 表示（該 claim 尚不存在）；名稱字元集不合法時退回 `ClaimId::from(name)`。
4. **F-CHD31 措詞**：legacy「互相去重成 NoLegalPath」發生在 Core 派工正規化（`job::reconcile_pending_ready`），`derive_next_step` 本身輸出兩個 ReadyJob；測試以前者斷言。建議 §12.2 補明。
5. **與 CC4 的重疊**：CC3 ② 的「部分就緒 → WaitChildren」需要 hook 讀 `child_outputs`（CC4 ②），本輪已實作父端取用（含 Done 分支、reject 不算就緒）；CC4 其餘項目（子端等待分支、父 merge 前守衛、`ClaimNotReady`）未做。
6. **混用**：同一宣告集合內 spawned 與 legacy 子 claim 混用時，legacy 未結案者不在 `child_outputs` → 視為未就緒，legacy reject 也不算就緒；規格未規範。

## 未完成項目

- 無（本項範圍內）。CC4～CC9 依編排者後續派工。

## 雲端環境操作紀錄

建立非 root 使用者 `builder`、`chmod o+x /root` 並開放 toolchain 讀取、repo `chown builder:builder`（不含 target 以外的權限變更）、`CARGO_HOME=/tmp/builder-cargo`、`apt-get install gcc-mingw-w64-x86-64`、git `safe.directory`。
