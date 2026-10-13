# M3 出關報告（WP15 預先起草）

**狀態：草稿，M3 尚未出關。** 依 `feature/m3-core`（HEAD `e588e51`）與 `docs/m3-spec.md` §14.6 撰寫，起草日期 2026-10-13。WP10、WP12b、WP13 尚未合併，依賴其結果的欄位標示為【待填：…】。本文件不宣稱出關，也不代表新增的 CI 或實機驗證。

## 0. 判定與摘要

- **判定：未出關。** E4（真實 harness 證據）與 E8（第 4 項 Thala usage 與實機驗收紀錄）未完成；E2、E3、E7 與 §12.3 其餘範圍多數依賴 WP10、WP12b、WP13。
- **已合併（依 merge 歷史）**：WP0（`m3-skeleton`）、WP1（`m3-domain-types`）、WP2（`m3-store-schema-0004`）、WP3（`m3-windows-spike`；第一備援由 `m3-windows-job-fallback` 實作）、WP4（`m3-store-api`）、WP5（`m3-git-adapter-ext`）、WP6（`m3-daemon-platform`）、WP7（`m3-launch-rediscover-cancel`）、WP8（`m3-agent-discovery`）、WP9（`m3-skill-scan`）、WP11（`m3-monitor-transport`）、WP12a（`m3-worktree-create`）。
- **未合併**：WP10（`wt/m3-core/m3-core-loop-harvest`）、WP12b（`wt/m3-core/m3-worktree-cleanup`）、WP13（`wt/m3-core/m3-cli-doctor`，唯讀參考 463e00d）。另有未合併的小包 `wt/m3-core/m3-wp7-followup`；HEAD 內 CurrentCandidate 輸入的 checkout 缺陷仍在（§7 第 1 項）。
- **阻擋項**：（1）`m3-wp7-followup` 未合併；（2）E4 真實 harness 證據與 E8 第 4 項；（3）WP10、WP12b、WP13 合併。

## 1. E1～E8 對照表

「存在」欄為 §12.3 具名測試在 HEAD 原始碼的核對結果（以函式名稱比對，`linux_`／`windows_` 前綴視為同一測試）；缺項明細見附錄 A。Run URL 來源為 §14.6 各 `m3-wpN-merge` 列（一次性分支 CI，合併前執行；Linux 與 Windows 在同一 run 內）。

| 出關 | 對應測試（§12.3） | 存在 | 狀態 | 兩平台 run URL |
|---|---|---|---|---|
| E1 Core／daemon 重啟可重接；輸出不依賴 parent | 25 項，例：`c8_a_core_kill_reattaches_same_attempt_same_generation`、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`、`s11_5_logs_survive_launcher_death` | 21／25 | 部分交付。WP6、WP7 已交付（WP7 為 stub Core 版）。真 Core 版（例 `c8_a_core_kill_mid_harvest_is_atomic`）【待填：WP10 合併後】。缺項見附錄 A | WP6：https://github.com/hamanpaul/paulsha-thala/actions/runs/38171637701　WP7：https://github.com/hamanpaul/paulsha-thala/actions/runs/38340594964　WP10：【待填】 |
| E2 model mismatch hard fail；provider 故障不拖垮無依賴 claim | 13 項，例：`c5_observed_model_mismatch_is_contract_violation`、`c6_executor_config_corruption_blocks_only_dependent_claim` | 2／13 | 未完成。其餘 11 項屬 WP10（`tests/c5.rs`、`tests/c6.rs` 尚未合併）【待填：WP10 合併後】 | WP8（adapter 層）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38195771069　WP1 無 merge 列【待填】　WP10：【待填】 |
| E3 `thala status` 的 agent／model 與實際可用性一致；discovery 0 付費呼叫 | 12 項＋`s17_2_*`八列，例：`s11_12_status_agents_equal_availability_table`、`s11_12_zero_paid_calls_argv_subset_of_command_table` | 10／12 | 部分交付（WP8 函式層）。`s11_12_declared_model_without_observation_is_labelled_unverified`、`s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch` 屬 WP13【待填：WP13 合併後】。E3 本體（CLI status）【待填：WP13 合併後】 | WP8：https://github.com/hamanpaul/paulsha-thala/actions/runs/38195771069　WP13：【待填】 |
| E4 skill 清單正確；新增 skill 後下一 job 不重啟即可見；每 job 有實際 skill 使用紀錄 | 14 項，例：`s9_6_1_status_skill_list_equals_directory`、`s9_4_excluded_files_never_materialized`；另需真實 harness 證據 | 7／14（fake 管線） | **未完成**。fake 管線 7 項存在，缺 7 項屬 WP10、WP13；真實 harness 證據 0 項（見 §5） | WP9（fake 管線）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38197388981　真實證據：【待填】 |
| E5 Windows Job Object／Linux process group 行為 | 5 項：`s11_2_linux_process_group_kill_reaches_grandchildren`、`s11_2_linux_setpgid_child_keeps_tree_alive_and_is_killed`、`s11_2_linux_daemon_kill_does_not_hup_job`、`s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name`、`s11_2_windows_job_object_contains_grandchildren` | 3／5 | 部分交付。Linux 兩項與 Windows reopen 項存在；`s11_2_linux_daemon_kill_does_not_hup_job` 未見；`s11_2_windows_job_object_contains_grandchildren` 在 HEAD 為不同名稱（【待確認】）。Windows 側採第一備援（§2） | WP6：https://github.com/hamanpaul/paulsha-thala/actions/runs/38171637701　WP3 第一備援（Windows）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38039298724 |
| E6 Unix socket／Named Pipe query＋cursor 補漏 | 9 項（全部） | 9／9 | 已交付 | WP11：https://github.com/hamanpaul/paulsha-thala/actions/runs/38199019794 |
| E7 builder 不能自行換 branch 或另開未登記 worktree | 6 項，例：`e7_uid_builder_cannot_write_refs_or_worktree_metadata`、`e7_builder_branch_switch_is_branch_mutation` | 1／6 | 未完成。5 項屬 WP12b（`tests/e7.rs` 尚未合併）【待填：WP12b 合併後】。同 UID 模式為契約降級（§6） | WP12a（UID 布局部分）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38186192774　WP12b：【待填】 |
| E8 canonical skills 補齊（七項登記，§9.7） | `s9_2_canonical_skill_pinned_copy_matches_manifest`、`s9_7_thin_skill_vendored_content_pinned_across_source_update`，加實機登記驗收紀錄（四項） | 2／2 | **未完成**。登記清單 6／7 registered；第 4 項 Thala usage 待 WP13 穩定後撰寫；實機驗收紀錄【待填】（§3） | WP9：https://github.com/hamanpaul/paulsha-thala/actions/runs/38197388981　實機：【待填】 |

## 2. Windows spike 決策（§6.6.3）

- 五條 spike 測試在 windows-latest 實測（§14.6 `m3-wp3-spike`）：BootId 穩定、Named Pipe 往返、wrapper 自我 assign、pwsh 版本與原生退出碼保真四條通過。
- 第一條 `spike_windows_job_object_reopen_by_name_after_creator_exit` 未通過：建立者與 wrapper 都退出、Job Object 內仍有 process 時，`OpenJobObjectW` 回 ERROR_FILE_NOT_FOUND（run `38037424668`）。
- **決策**：依 §6.6.3 (b) 採預先授權的第一備援。wrapper 以可繼承旗標持有 Job Object handle，spawn shell 時由 shell 繼承，使 job 內 process 持有 handle、名稱隨 job 存續；另加「wrapper 先被殺」變體。由 `m3-windows-job-fallback` 實作（merge `c730855`），windows-latest 驗證通過（run `38039298724`：重開、wrapper 先被殺變體、全部結束後名稱消失皆綠；名稱消失檢查以輪詢判定）。
- (c) 未觸發，未採用任何非 Job Object 方案。
- E5 的「只有 Job Object 方案算數」由第一備援滿足（Windows 側 `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` 存在）。

## 3. E8 七項登記清單（§9.7）

來源：`crates/thala-daemon/tests/fixtures/canonical-skills.json`（schema 1，7 項）。實機驗收紀錄尚未產生。

| # | 計畫項 | 登記方式（清單） | 清單狀態 | 實機驗收（(2) 格式有效、(3) 連續掃描一致） |
|---|---|---|---|---|
| 1 | OpenSpec-oriented workflow | custom-skill（`openspec-workflow`，來源為 custom-skills repo，commit 已記） | registered；digest（Linux／Windows）皆有值 | 【待填】 |
| 2 | Superpowers-equivalent 規劃／實作 | symlink（`superpowers`：brainstorming、writing-plans、executing-plans、test-driven-development；版本 6.4.1） | registered | 【待填】 |
| 3 | paulsha-conventions | symlink（`paulsha-conventions-preflight`） | registered | 【待填】 |
| 4 | Thala usage | 撰寫（WP13 穩定後） | **pending** | 【待填】 |
| 5 | adversarial review | custom-skill（`adversarial-review`） | registered | 【待填】 |
| 6 | preflight-ci | shared-entry（與第 3 項共用 conventions entry） | registered | 【待填】 |
| 7 | JEV／System One access | existing-installation（`typesafe-ai`） | registered | 【待填】 |

- 第 4 項未交付，E8 **未完成**（§9.7：Thala usage 交付前 E8 保持未完成）。
- (4) 執行內容受 pin：`s9_7_thin_skill_vendored_content_pinned_across_source_update`（HEAD 有 `linux_`、`windows_` 兩版）存在，WP9 合併 CI 通過。
- 固定副本含可執行腳本：`crates/thala-daemon/tests/fixtures/canonical-skills/preflight-ci/scripts/preflight.sh` 在 git index 為 100755（已核對）。

## 4. §14.5 owner 政策項狀態

| # | 政策項 | 狀態 | 出處 |
|---|---|---|---|
| 1 | 憑證檔複製（codex、claude） | owner 已裁決。出貨表 `credential_files` 已列：codex `.codex/auth.json`、claude `.claude/.credentials.json`。claude 只在 OS keychain 時改指向並記 doctor `CredentialNotCopied`；keychain 的實機查明【待填】 | §14.5 第 1 項；§8.2；§14.6 `m3-wp8-merge` |
| 2 | agy 是否納入派工 | owner 已裁決：只 discover。出貨表 `dispatch_enabled=false` | §14.5 第 2 項 |
| 3 | 同 UID opt-in 與 UID 分離部署 | owner 已裁決：允許 opt-in，`ship_required` 的 evidence 不採同 UID 結果，M3 不 ship。`Authorization.same_uid_opt_in` 與派工、launch 重查的程式位置已 grep 核對（未逐行驗證） | §14.5 第 3 項；§14.6 `m3-owner-1010-wp1`、`m3-threat-a2-wp1` (1) |
| 4 | canonical skills 交付方式 | owner 已裁決：登記既有安裝。清單 6／7 registered，Thala usage 待 WP13 | §14.5 第 4 項；§9.7 |
| 5 | 人工解除「未機械確認退出」的派工禁止 | 編排者暫定，待 owner 複核。M3 不提供人工解除旗標（`--accept-overlap-risk` 已自規格刪除）；`thala doctor --confirm-absent` 只重查程序樹、不寫列 | §14.5 第 5 項；§14.6 `m3-threat-a2-wp1` (3)、`m3-threat-a2-0004` (1) |
| 6 | #1302 與 E7 的保證強度 | owner 已裁決：威脅模型 A（§1.0）。WP6 的受信任 runner 已合併；E7 的 UID 分離保證與收取時一致檢查，WP12b 未合併 | §14.5 第 6 項；§14.6 `m3-owner-1010-wp1` |
| 7 | 其他契約變更暫定（Q-02、Q-29、Q-43、Q-44、Q-46～Q-49） | 編排者暫定，依暫定實作；owner 未複核 | §14.5 第 7 項 |
| 8 | 範圍：本機 Merge、V8、E0 劇本延至 M4 | 已延後。`Merge` 等仍回 `m2-not-implemented` | §14.5 第 8 項；§7.10 |
| 9 | gate 定義檔與 runner 格式；unsafe 政策 | 編排者預設。WP6 已合併（`.thala/gates/<id>.json`、`runner=cargo-test`／`runner=worktree-exec`；daemon crate `unsafe_code="deny"`） | §14.5 第 9 項；§14.6 `m3-wp6-merge` |
| 10 | 允許使用的 model 清單 | 沿用 owner 10-08 裁決。harness JSON 與裁決一致：codex `gpt-6-luna`、`gpt-6-astra`；claude `claude-haiku-5-5`、`claude-sonnet-5-5` | §14.5 第 10 項 |
| 11 | M1 對 Blocked 類失敗的過濾 | 不改 M1；M3 不合成 Blocked 類失敗，維持 M1 行為 | §14.5 第 11 項；§13.6 |
| 12 | E4 真實 harness 出關門檻（Q-54） | 編排者暫定，待 owner 複核（fail-closed）。目前未滿足，E4 未完成 | §14.5 第 12 項；§12.3 E4 列 |

## 5. E4 真實 harness 證據（未完成）

- 目前沒有任何 `dispatch_enabled` harness 在真實環境跑過真實 job。本文件不宣稱 E4 完成。
- 出貨表現況（`crates/thala-daemon/harness/*.json`）：codex、claude 的 `dispatch_enabled=true`，`skill_support=unknown`、`skill_usage_reporting=false`；agy 的 `dispatch_enabled=false`。依 §9.6，未查明的 skill 交付與使用回報能力使 required skill stage 不合格（fail-closed）。
- 需補的證據，每個 `dispatch_enabled` harness 各一組：
  1. 查明並寫入出貨表的 skill 交付方式與使用回報能力（`skill_support`、`skill_usage_reporting`）。
  2. owner 實際環境中至少一個真實 job 的 skill 交付紀錄：materialized skill mount 的內容與 digest 與 pinned digest 相符。
  3. 同一 job 的 skill 使用紀錄（`job_results.used_skills_json`，§9.6）。
  4. 真實 job 的識別資料：job id 與 attempt、harness、observed model、時戳、terminal 與 run 紀錄。
  5. `thala status` 的 skill 清單，以及新增 skill 後下一個 job 的可見性（需 WP10 真 Core 與 WP13 CLI；【待填：WP10、WP13 合併後】）。
- 假 harness 測試（`s9_6_1_*`、`s9_4_*` 等）只證明管線，不計入真實證據。

## 6. isolation level（§0.5-33）

- **同 UID 模式**（`same_uid_execution_enabled=true` 且 claim 授權 `same_uid_opt_in`）：結果標 `isolation = same_uid_opt_in`。E7 的契約降級為「收取時一致」，不再保證 builder 不能自行換 branch（§0.5-33、§1.0）。`ship_required` gate 的 evidence 不採同 UID 結果（§6.9.2）。M3 不 ship。
- **UID 分離模式**：僅 Linux root、git 布局合格且設定 persona 與 core UID 時啟用。共用 refs、`worktrees/` 登記、config、hooks 由權限保護（§6.9.1）。CI 以 root 步驟執行 `#[ignore]` 測試（共 23 處）驗證。
- M3 dogfood 環境（WSL2、非 root）為同 UID 模式，E7 結論只能到「收取時一致」。

## 7. owner 知悉事項

1. **`m3-wp7-followup` 未合併（阻擋項）**：HEAD 的 `checkout_for_job` 對 CurrentCandidate 輸入回傳 candidate ref 名稱，而非 commit；reviewer、gate 等以 candidate 為輸入的 job 無法正確 launch。daemon 對已收取 job 補寫 `tree_exited` 退出列的修正也在該小包。（`m3-wp12b-r6-rulings` (1)(a)(b)）
2. **C5 放寬（codex 身分來源）**：codex 的 observed model 改取 harness 寫入的 rollout 檔（經 stdout 的 `thread.started.thread_id` 連結），不是 stdout；payload 自報 model 仍忽略。claude 改用 `stream-json` 的 `assistant` 事件。待 owner 覆核。（`m3-wp8-r1-rulings` (a)(b)；`m3-wp8-merge` 後續 (2)）
3. **prompt 經 stdin**：出貨表改為 stdin 交付（codex 以 `-`、claude 無 prompt 參數），`{prompt}` 展開為路徑，`dispatch_enabled` 表不得含 `{prompt}`。wrapper 以唯讀 handle 開啟 `prompt.md` 作為 harness 的 stdin（`crates/thala-daemon/src/wrapper.rs` 已見）。（`m3-wp8-r4-rulings` (a)(b)）
4. **`within_allowed_scope` 在 M3 恆為 true**：`Spec.scope` 為自然語言，不做機械判定；範圍保證來自收取時既有檢查與 gate、reviewer stage。（`m3-wp10-r1-rulings` (a)）【WP10 未合併】
5. **M1／M2 推導新增 builder 產出者規則**：SatisfyUntilDone 或 CrossValidation、無 candidate、有 Missing 驗收標準時，builder 為產出者；`CandidateNotRetained` 計為 builder 的一次失敗並計入 retry。M1 §6.5 與 M2 §6.4（第 4 段 `find_producers`）的字面未改，需 owner 同意。（`m3-wp10-r6-rulings` (a)(b)、`m3-wp12b-r6-rulings` (c)；規格 §13.2 第 15 列、§13.6）【WP10 未合併】
6. **store busy 重試期限（實作待確認）**：裁決為無進度期限，連續 120 秒無任何提交才回 BUSY，總上限 600 秒，取代 30 秒期限（`m3-wp10-int-rulings` (a)、`m3-wp10-r7-rulings` (g)）。**HEAD 的 `crates/thala-store/src/write.rs` 仍為 `IMMEDIATE_RETRY_TIMEOUT = 30 秒`，未見 `data_version` 無進度判定**；`m3-wp7-merge` 後續 (5) 的「已依 m3-wp10-int-rulings (a) 改為無進度期限」與 HEAD 不符（【待確認】：實作是否在 WP10 分支）。
7. **root 退回缺具體原因**：root 執行但 git 布局不合格時退回同 UID 模式，doctor 只寫 `UidSeparationUnavailable`，未指出具體原因（例如缺 `.git/worktrees`）。補具體原因與全新 repo 布局初始化列為 M4 thala-init。（`m3-wp7-merge` 後續 (3)）
8. **runtime_root 單 daemon 獨佔**：`<runtime_root>/runtime.lock`，`thala-daemon.rs` 已見實作。（`m3-wp7-r14-rulings`）
9. **原子寫入暫存檔名**：`<name>.<pid>.<sequence>.tmp`，`envelope_io.rs` 已見實作；crash 留下的暫存檔不自動清除、不被讀取。`envelope_io.rs` 另有寫入時清除舊式固定名 `<name>.tmp` 的處理，與「不自動清除」的描述範圍不同（【待確認】）。（`m3-wp7-r12-rulings` (a)；`m3-wp7-merge` 後續 (2)）
10. **同 UID 模式的 E7 降級與 E4 門檻的 fail-closed 暫定**：見 §6 與 §4 第 12 項，需 owner 覆核。
11. **`thala` CLI 與 `thala-core` 在 HEAD 為空 `main`**（WP13、WP10 未合併）。README 的 CLI 段落依 WP13 分支 463e00d，合併後核對。
12. **E4 的 skill 能力未查明**：codex、claude 的 `skill_support` 為 unknown（§5）。
13. **§12.3 測試缺項**：HEAD 未見部分具名測試，明細見附錄 A。其中部分屬已合併 WP 範圍（WP6、WP7、WP9），需確認是遺漏或改名（【待確認】）。

## 8. M4 交接項目（§14.6 標為 M4 者）

1. submodule 基準：M3 對含 gitlink 的 worktree fail-closed，M4 再定 submodule 基準（`m3-wp5-r1-rulings` (a)）。
2. WorktreeExec 子程序偵測的 symlink 規避：依威脅模型 A 不在 M3 範圍，M4 容器內以固定 image 處理（`m3-wp6-merge` (2)）。
3. **production toolchain 全域可讀**：CI root 步驟以 `chmod o+x "$HOME"` 讓 persona UID 執行 runner 的 rustup toolchain；production 的 toolchain 應為全域可讀安裝（`m3-wp6-merge` (3)；本節依該列記錄）。
4. Windows 側 git 逾時只終止 git 本身，filter 子程序可能殘留，M4 容器處理（`m3-wp12a-r1-rulings-2`）。
5. thala-git 期限入口的群組終止依賴外部 kill 執行檔，M4 容器確認存在（`m3-wp12a-merge` (3)）。
6. Unix endpoint 權限仍跟隨 symlink，M4 強化（`m3-wp11-merge` (3)）。
7. 細粒度 scope 的機械判定，M4 再定（`m3-wp10-r1-rulings` (a)）。
8. store 寫入上限的已知限制（停滯 120 秒、總上限 600 秒），M4 評估改為可延後重試的寫入工作（`m3-wp10-r7-rulings` (g)）。
9. root 布局不合格的具體 doctor 原因與全新 repo 布局初始化，M4 thala-init（`m3-wp7-merge` (3)）。

## 9. 【待填】與【待確認】清單

**【待填】**
- WP10 合併後：E1 真 Core 版、E2、E3 與 `s11_12_stuck_harness…`（WP13）、E4 真 Core 整合、S5 regression、#1302 的 WP10 部分、`c5_*`、`c6_*`，以及對應的兩平台 run URL。
- WP12b 合併後：E7 其餘 5 項、S8 其餘 3 項，以及 E7 收取時一致判定的實作證據。
- WP13 合併後：E3 本體（CLI status）、E4 CLI 版（`thala status` 的 skill 清單）、E8 第 4 項 Thala usage、`thala status` 實機紀錄。
- 無 `m3-wpN-merge` 列的 WP0、WP1、WP2、WP4、WP5 的 run URL：【待填：§14.6 無 merge 列】。
- E8 實機驗收紀錄（日期、`thala status` 輸出片段、各 entry digest、連續兩次掃描結果）。
- E4 真實 harness 證據（§5 第 1～5 項）。

**【待確認】**
- store busy 無進度期限的實作位置（HEAD 為 30 秒常數）；`m3-wp7-followup` 的合併時機。
- 缺項測試的歸屬與名稱：`s11_2_linux_daemon_kill_does_not_hup_job`；`s11_2_windows_job_object_contains_grandchildren`（HEAD 為 `windows_s11_2_job_object_contains_assigned_process`）；`s11_2_daemon_sigterm_leaves_jobs_running` 的 Windows 版；`c4_1302_*` 六項（WP6 範圍）；`s7_2_pending_ready_job_not_redispatched`；`s12_reserve_not_duplicated_on_refused_launch`；`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned`；`c8_confirm_absent_with_expected_build_and_live_process_never_redispatches`；`c8_no_expected_build_job_continues_after_confirmed_exit`；`s7_2_stage_with_unconfirmed_exit_is_not_redispatched`。
- 舊式 `<name>.tmp` 寫入時清除（`envelope_io.rs`）與「不自動清除」描述的範圍。
- M1 §6.5 與 M2 §6.4 規格文字修改的 owner 同意（§7 第 5 項）。
- claude keychain 指向方式的實機查明；codex、claude 的 skill 交付與使用回報能力查明結果。

## 10. 驗證

- naming lint：`cargo test -p thala-domain --test naming_lint` 結果 **19 passed; 0 failed**（2026-10-13，於暫存目錄編譯）。
- 本輪未執行其他 cargo test，未啟動 daemon 或任何 thala 程式，未呼叫付費 API。
- 本文件與 README 不含個人絕對路徑（R-21）。
- 未 commit、未 push；`changelog.d/m3-core.md` 為未 commit 狀態。

## 附錄 A：§12.3 測試存在性核對（HEAD `e588e51`）

- **E1 缺 4**：`c8_a_core_kill_mid_harvest_is_atomic`（WP10 真 Core）；`c8_confirm_absent_with_expected_build_and_live_process_never_redispatches`、`c8_no_expected_build_job_continues_after_confirmed_exit`、`s7_2_stage_with_unconfirmed_exit_is_not_redispatched`（歸屬【待確認】）。
- **E2 缺 11**：`c5_observed_model_mismatch_is_contract_violation`、`c5_unobservable_identity_is_not_silent_success`、`c5_payload_self_reported_model_ignored_native_identity_used`、`c5_ignored_option_is_contract_violation`、`c6_local_gate_completes_when_all_subscriptions_unavailable`、`c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step`、`c6_executor_config_corruption_blocks_only_dependent_claim`、`c6_missing_cli_marks_doctor_other_harness_continues`、`c6_malformed_snapshot_is_not_persisted_and_projection_survives`、`c6_timeout_classified_timeout_not_unknown`、`c6_one_claim_facts_error_does_not_stop_tick`。
- **E3 缺 2**：`s11_12_declared_model_without_observation_is_labelled_unverified`、`s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch`（WP13）。
- **E4 缺 7**：`s9_6_1_new_skill_visible_to_next_job_without_restart`、`s9_6_1_broken_skill_reported_not_swallowed`、`s9_6_1_every_job_records_list_digest_and_used_skills`、`s9_4_skill_mutated_during_job_is_input_mutation`、`s9_6_required_skill_omitted_is_contract_violation`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage`、`s9_6_required_skill_runtime_unreported_is_contract_violation`。
- **E5 缺 2**：`s11_2_linux_daemon_kill_does_not_hup_job`（未見）；`s11_2_windows_job_object_contains_grandchildren`（HEAD 為 `windows_s11_2_job_object_contains_assigned_process`，【待確認】）。
- **E7 缺 5**：`e7_builder_branch_switch_is_branch_mutation`、`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated`、`e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`、`e7_builder_seed_metadata_edit_is_input_mutation`、`e7_readonly_job_detached_head_is_not_violation`（WP12b）。
- **S5 缺 4**：`c3_1306_live_recoverable_failures_never_block`、`c3_1307_long_job_does_not_block_control_plane`、`c3_1338_live_restart_always_has_exit`、`c3_1170_live_status_shows_exactly_admittable_actions`。
- **S8 缺 3**：`s17f_6_cleanup_zero_after_real_claim_close`、`s17f_2_reconcile_moves_only_orphans_under_worktree_root`、`s17f_4_remove_failure_after_deleted_is_retried_after_restart`（WP12b、WP13）。
- **S1 缺 1**（非 M3 出關）：`s11_12_credential_removed_reflected_on_rediscover`。
- **#1302 缺 10**：`c4_1302_uid_worktree_exec_bootstrap_via_argv_and_evidence_pipe`、`c4_1302_worktree_exec_unloaded_or_child_process_package_is_history_only`、`c4_1302_cargo_test_args_forwarded_only_ignored_failure_is_fail`、`c4_1302_declared_local_but_external_program_executed_is_history_only`、`c4_1302_worktree_exec_tracked_script_with_package_in_worktree_binds_build`、`c4_1302_worktree_exec_installed_package_loaded_outside_worktree_is_history_only`（以上六項歸屬 WP6 範圍，【待確認】）；`c4_1302_reviewer_result_measured_and_applied`、`c4_1302_non_current_harvest_does_not_raise`、`c4_379_harvest_payload_verdict_is_ignored`、`c4_379_review_verdict_from_findings_not_payload_field`（WP10）。`c4_1302_live_*` 0 項（【待確認】）。
- **§11.7 缺 3**：`s7_2_pending_ready_job_not_redispatched`、`s12_reserve_not_duplicated_on_refused_launch`、`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned`（【待確認】）。
