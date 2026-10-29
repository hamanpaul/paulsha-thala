# r83 雲端報告：m5-isolation-egress（WP8）ISO-3

- 起點 HEAD：`9a8b871f066f8f946aac237d807df942cc77375b`（已核對相符）
- wt 分支新 commit：`0ee4dae3be26424181503485bb62d83466362f1c`（單一 commit，已推送 `wt/m5-core/m5-isolation-egress`）
- 判定：所有測試失敗皆屬環境因素（逐一列於下方「失敗逐一判定」），其餘驗收全部通過；依編排者補充第 3 點提交並推送。未為環境問題修改任何測試或產品碼。

## 做了什麼

### domain（thala-domain）
1. `BlockedReason::IsolationIncident { job: JobRef, kind: String }`（比照 `ChildClaim` 的 additive 先例）。
   - kind 採**字串**：pub enum 的 pub 欄位若用 pub(crate) 列舉會觸發 `private_interfaces`（-D warnings 失敗）；值域已由 `isolation_incidents.kind` 的 CHECK 限定 8 種，且與 store 列同形。
   - exhaustive match 機械補 arm：`projection.rs` 的 `blocked_label`、`next_step.rs` 既有測試 `blocked_reason_variants_are_the_specified_set`（只加新 arm，既有期望未改）。
2. `ClaimFacts.unresolved_isolation_incidents: Vec<IsolationIncidentRecord>`，`#[serde(default, skip_serializing_if = "Vec::is_empty")]`（比照 `child_spawns`；空清單時 wire 與 ISO-3 前完全相同）。
   - 元素型別 `IsolationIncidentRecord { incident_id: String, job: JobId, attempt: u32, kind: String }`，只含任務明列四欄；名稱以 `Record` 後綴通過 naming lint。
3. `derive_next_step`：
   - 持久 closure 仍最先處理（已結案 claim 直接 `Close(closure)`，不受事故影響）。
   - 之後照常算 reconcile／definitions／criteria；若未裁決事故非空 → 直接回 `Continue`，actions 全為 `Blocked(IsolationIncident)`，**不跑 producer、授權、排程與 close 推導，不發 judgment**；同 job＋kind 去重、依 detected_seq。trace 保留 reconcile 與 criteria，producers／authorized／scheduled 等為空。
   - 截止（`blocked_deadline_passed`）後**不轉** `ResolveBlocked` 提問：回答 ResolveBlocked 只會記 `BlockedResolved`，清不掉事故；解除只能經 ISO-2 的 `resolve_isolation_incident`。
4. `InspectView::Job` 加 `isolation_suspect: bool`（`serde(default)`，false 不序列化，舊 wire 不變）。

### store（thala-store）
- `facts/m5.rs`：新增 `pub(crate) load_claim_unresolved_isolation_incidents`，重用 ISO-1 的同一查詢（`load_isolation_incidents_by_status` 加 claim 條件參數，既有三個 pub 函式行為不變）。
- `facts.rs` 共同交易載入器 `load_claim_facts_in_transaction` 填入該 claim 的未裁決事故（清理與否不論）。
- 無新 pub store API、無 schema 變更。

### daemon（thala-daemon）
- `monitor/server.rs` 的 inspect job：以 `facts::load_isolation_incidents`（全部歷史，含已裁決）推導 `isolation_suspect`。未裁決事故 → ClaimFacts → claim blocked；歷史事故 → job suspect，兩者分開，不混用。

### 機械補欄位
- `thala-testkit/src/builders.rs`、domain `facts.rs` 測試 helper、store 載入器、`thala-daemon/tests/monitor.rs` 三個 `InspectView::Job` literal（只加欄位）。

## 測試（先紅後綠；filter：`m5_iso5_`）

先加型別／欄位骨架（行為未接）→ 寫測試確認紅 → 實作轉綠。

| 測試 | 紅燈訊息（實作前） |
|---|---|
| domain `m5_iso5_blocked_unresolved_incident_blocks_whole_claim_and_independent_stage`（review 執行中有事故，unit-gate 本可派工） | `left: [ReadyJob(unit-gate), Waiting(RunningJob(review))]` vs `right: [Blocked(IsolationIncident)]` |
| domain `m5_iso5_blocked_incident_of_other_job_still_blocks_claim_without_asks`（去重、截止後不提問） | 同上，ReadyJob(unit-gate) 仍派出 |
| domain `m5_iso5_blocked_resolved_incident_restores_baseline_derivation`（裁決後推導與從未出事完全相同） | `matches!(… [Blocked{IsolationIncident}])` 失敗 |
| domain `m5_iso5_blocked_unresolved_incident_overrides_close_derivation`（SimGit 合併後本會 Close(Done)） | `open claim closed unexpectedly: Done(DoneRecord{…})` |
| domain `m5_iso5_blocked_closed_claim_keeps_persisted_closure` | 骨架即綠（守護已結案語意） |
| domain `m5_iso5_blocked_wire_shape_and_facts_default` | 骨架即綠（wire 形狀與舊 facts 相容） |
| store `m5_iso5_facts_loader_lists_only_unresolved_incidents_of_this_claim`（已裁決、他 claim 事故不入；清理≠裁決；歷史保留） | `left: []` |
| store `m5_iso5_facts_loaded_incident_blocks_claim_until_owner_resolution`（經 ISO-2 retry 後解除） | `left: [ReadyJob(build)…]` |
| daemon lib `monitor::server::iso5_inspect_tests::m5_iso5_suspect_inspect_keeps_mark_after_resolution_while_block_lifts`（裁決後 blocked 解除、suspect 仍在） | `an incident marks its attempt suspect` |

domain 測試放在新檔 `crates/thala-domain/tests/m5_iso5_isolation_incident.rs`（需要 testkit 的 SimGit 與 builder，單元測試模組無法共用同一 domain 型別）；全部只用記憶體／暫存目錄與 store 既有寫入 API。

## 驗收命令結果

執行環境說明：雲端容器以 root 執行。依編排者補充第 2 點，以「root 編譯＋cargo runner 經 `setpriv` 降為 uid 1000、清空所有 capability 執行測試二進位」近似 CI：
- 工作樹暫時 chown 給 uid 1000（結束後已還原 root，再提交）；測試 HOME 指向 `target/` 下暫存目錄。
- 測試需直接呼叫工具鏈（`CARGO` 指向的 bin），toolchain 暫時複製到 `target/` 下並以 runner 的 `CARGO`／`PATH` 指向（結束已刪除）；未在任何家目錄寫 `.cargo`。
- `CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0` 只為節省磁碟（曾因 debuginfo 產物 20G 用盡額度），不影響測試語意；target 沿用同一目錄，未複製。

| 命令 | 結果 |
|---|---|
| `cargo fmt --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings`（workspace） | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`（apt 安裝 `gcc-mingw-w64-x86-64` 後） | 通過 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . domain-deps`、`fmt` | ALL_GATES_OK |
| 本項 filter（domain／store／daemon lib 的 `m5_iso5_`） | 全綠（domain 6、store m5_iso5 21、daemon 1） |
| `cargo test --workspace --no-fail-fast`：thala-domain | 全綠（含 naming_lint、lib 364） |
| 同上：thala-store／testkit／git／init（非 root） | 831 passed、0 failed（root 下 store 有 28 個 MaintenanceLockInvalid，見判定 5） |
| 同上：thala-daemon（無 feature） | lib 560 passed／1 failed；整合 90 個 target 中 88 個全綠，合計 132 passed／4 failed |
| `cargo test -p thala-daemon --features test-support --no-fail-fast` | lib 608 passed／1 failed；整合 90 個 target 合計 1210 passed／6 failed（`release` 整體超過工具 600 秒上限，改逐項 `--exact`，34/34 通過） |
| 重建後複驗（基線對照之後） | domain lib、store 全部（545）、daemon m5_isolation_egress／monitor／inspect／core_loop／harvest 全綠；clippy 與 Windows 六條重跑全綠 |

## 失敗逐一判定（全部為環境因素）

1. `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`（daemon lib，有無 feature 皆是）：`thala-ctl.d/sync-skills.sh: line 43: rsync: command not found`。容器未安裝 rsync。
2. `m5_pi_vertex` 三項（`s17_1_pi_vertex_api_key_mode_passes_owner_location_through`、`s17_1_pi_wrapper_maps_endpoint_env_without_argv_secret`、`sp2::s17_1_pi_google_profile_selects_provider_flag_from_spike_locked_1_3_0`；有無 feature 皆是）：`SP2 需要 Node.js，不得跳過鎖定套件的複核: NotFound`。容器未安裝 Node.js。
3. `m5_egress_capture_scripts::m5_egr_capture_lifecycle_start_stop_status_stub`（有無 feature 皆是）、`skills::linux_s9_4_test_process_output_reaping_kills_descendants_on_parent_exit`（test-support）：兩者都斷言 kill 後 `/proc/<pid>` 立即消失。容器 PID 1 是 `process_api`，孤兒行程被 kill 後會以殭屍（`state=Z ppid=1`）殘留約 1 秒；以 `sh -c 'sleep 100 & echo $!'` 後 kill 實測重現。
4. `crash::s17f_k4_crash_after_spawn_adopts_running_wrapper`（test-support，並行時）：`ForeignProcess` vs `Alive`（launcher abort 後 wrapper 存活判定）。同一二進位單獨跑時有過有不過；序列跑時共用同一 helper 的 `s11_7_crash_after_spawn_adopts_running_wrapper`、`s17f_k11_crash_after_sqlite_launch_reattaches_without_redispatch` 偶見同一斷言失敗。**基線對照**：暫時把工作樹還原成 HEAD（`9a8b871`，不含本項）、在同一 target 重建 crash 測試後序列跑兩次，基線同樣失敗（第 1 次 3 項、第 2 次 1 項）→ 非本項造成。還原後 `git diff` 與原 patch 逐位元一致，並 touch 後全部重建複驗。
5. root 身分：以 root 直接跑時 store／daemon 大量 `MaintenanceLockInvalid("root 不可在 state database 不存在時建立維護鎖")`（產品碼刻意拒絕 root 新建 DB）；已以非 root 執行覆蓋，上列 1～4 以外全部通過。

## spec_gaps／待裁決

1. **status 檢視**：`ClaimStatusView` 沒有 per-job 結構，本項只在 inspect 的 job 檢視加 `isolation_suspect`；status 透過 rendered 的 Blocked 標籤（`job X@N 有未裁決的隔離事故（kind），等 owner 裁決`）可見受阻 job 與 kind。若要 status 也列 suspect job，需規格外新欄位，未做。
2. **suspect 的 kind 範圍**：採「該 attempt 有任何隔離事故（8 種 kind，不論裁決與清理）即 suspect」；規格 §9.1 第 6 點只列 Leak／Residue／Missing／Diverged。若要限縮需裁決。
3. **提問**：未裁決事故不轉 `ResolveBlocked` 提問（理由見上）；owner 裁決入口（CLI 等）與 doctor `IsolationLeak` 對應未在本項範圍。
4. **daemon 既有 overlay**（未改，非本項檔案）：`core_loop::derive_core_step_with_gate` 的 `broken_required_skill_name` 可能在初次推導後把 step 換成 `Blocked(RequiredSkillInvalid)`，蓋掉 IsolationIncident 標籤（仍不派工，安全不受影響）；pending Ready 會被既有 `reconcile_pending_ready` supersede（UID 依 ISO-1 守衛保持持有）。
5. 事故寫入端（daemon 呼叫 `record_isolation_incident`）尚未接線，屬後續子任務；本項只做 facts→domain 與 inspect 呈現。
6. `thala inspect --text` 未顯示 suspect（JSON 已有）；未改 cli.rs。

## 未完成項目

本項範圍內無。
