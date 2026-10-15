# M3 出關報告（WP15 預先起草）

**狀態：M3 出關（Linux 實機，2026-10-15；生效前提 feature 最終 CI 已兩平台全綠：`a5aa78a`，run 38684635153，見 §9）。** 依 `feature/m3-core` 與 `docs/m3-spec.md` §14.6 撰寫，起草日期 2026-10-13；第二輪（同日）依唯讀核對者結論修正附錄 A、§1 缺項數字與規格 §12.3 測試名稱。核對基準為 HEAD `c606a80`（`crates/` 與 `feature/m3-core`（`e7b8a2b`）相同）。WP10 與 WP12b 已於 2026-10-14 合併（見下方補記），WP13 已於 2026-10-14 合併（見下方四補），依賴其結果的欄位已填入。2026-10-14 補記：docs worktree 已 merge `feature/m3-core`（至 `6866af2`），§0、§3、§5、§7、§8、§9 與附錄 A.3、A.6 已依此更新；§1 與附錄 A.1～A.5 的核對基準仍為 `c606a80`、`e7b8a2b`。2026-10-14 再補：WP10 已合併（`m3-wp10-merge`，合併 commit `6042265`，`feature/m3-core`），§0、§1（E1、E2、E4 的 WP10 部分）、§5、§7、§9、§10 與附錄 A.3-2、A.6 已依此更新；2026-10-14 三補：WP12b 已合併（`m3-wp12b-merge`，合併 commit `deff0de`，`feature/m3-core`），§0、§1（E7 列）、§4 第 6 項、§7 第 24～28 項、§8 第 11～12 項、§9、§10、附錄 A.6 已依此更新；WP13 已合併（見四補）。§1 的 E7 列依 WP12b 後的 HEAD 更新，其餘核對基準仍為 `c606a80`。2026-10-14 四補：WP13 已合併（`m3-wp13-merge`，合併 commit `235c88f`，`feature/m3-core`），§0、§1（E3、E4、E8 列）、§3、§4 第 1 與第 4 項、§5 第 5 項、§7 第 11 項與第 29～31 項、§9、§10、附錄 A.2、A.6 已依此更新；docs worktree 已 merge `feature/m3-core`（至 `91e5a70`）。2026-10-15 E4 實機證據取得後，本文件依 §0 判定出關；以下各段的歷史補記保留原日期敘述，與 §0 不一致處以 §0 與 §5 為準。

## 0. 判定與摘要

- **判定：出關（Linux 實機；Windows 真 harness 與容器內實跑屬 M4）。** 依本文件既有準則逐項重判，E1～E8 皆成立：E4 於 2026-10-15 取得 codex、claude 各一組 Linux 實機真實 job 證據（§5）；E8 實機驗收同日完成（§3）；E3 於 WP13 合併後交付（§1）。E4 的 M4 項目（Windows 真 harness、容器內實跑）不在本判定範圍，列於 §8。E1／E4 規格 §12.3 列名的兩個 `_core_half` 測試皆存在於 HEAD（`crates/thala-daemon/tests/harvest.rs` 的 `c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half`、`crates/thala-daemon/tests/core_loop.rs` 的 `s9_6_1_new_skill_visible_to_next_job_without_restart_core_half`）；規格 §12 未列不帶後綴的 daemon 半邊，無缺口。2026-10-15 E4 門檻（§14.1 第 53 項，fail-closed：每個 `dispatch_enabled` harness 須有真實環境證據）以實機證據滿足，未放寬。
- **已合併（依 merge 歷史）**：WP0（`m3-skeleton`）、WP1（`m3-domain-types`）、WP2（`m3-store-schema-0004`）、WP3（`m3-windows-spike`；第一備援由 `m3-windows-job-fallback` 實作）、WP4（`m3-store-api`）、WP5（`m3-git-adapter-ext`）、WP6（`m3-daemon-platform`）、WP7（`m3-launch-rediscover-cancel`）及其後續包（`m3-wp7-followup`，2026-10-14 合併）、WP8（`m3-agent-discovery`）、WP9（`m3-skill-scan`）、WP10（`m3-core-loop-harvest`，`m3-wp10-merge`，2026-10-14 合併，merge `6042265`）、WP11（`m3-monitor-transport`）、WP12a（`m3-worktree-create`）、WP12b（`m3-wp12b-merge`，merge `deff0de`，2026-10-14）。
- **已合併**：WP13（`m3-wp13-merge`，合併 commit `235c88f`，2026-10-14；CLI 與 doctor）。WP12b 已於 2026-10-14 合併（原分支 `wt/m3-core/m3-worktree-cleanup`，commit `3030618`）。WP7 後續包 `m3-wp7-followup` 已於 2026-10-14 合併（§7 第 1 項）。
- **阻擋項**：無。E4 實機證據於 2026-10-15 取得（§5）；生效前提 feature 最終 CI 已滿足：`a5aa78a` run 38684635153 Linux＋Windows 全綠（§9）。
- **附錄 A 核對（第二輪）**：原列 52 項為改名 9、待合併分支上已存在 40、併入他測試 1、真缺 2（A.3-2、A.3-3）。另 #1302 UID 版 (b) 斷言為 WP6 已合併範圍的真缺（A.3-1）。與唯讀核對者結論相比，已合併 WP 的真缺由 2 項減為 1 項：Windows sigterm 測試經 grep 確認存在，僅需改名（規格 §12.3 E1 已更新）。2026-10-14 補記：A.3-1 已由 `m3-wp7-followup` 解決，已合併 WP 的真缺為 0 項。

- **2026-10-15 補記（thala-usage 交付）**：E8 第 4 項 `thala-usage` 已交付（清單、固定副本與 digest 已驗，§3）。E4 曾考慮改列為 M3 非目標；經核對，「不跑真 agent」是計畫 M1 列的非目標（L2061），M3 列的非目標只有 pi production fallback、container production deployment 與遠端主機，且規格 §14.1 第 53 項與 §9.6／§9.7 明定 E4 須每個 `dispatch_enabled` harness 的真實環境證據，因此當時 E4 維持未完成。（已被取代：同日稍晚以本機 WSL2 真實 harness job 取得 E4 證據，門檻未放寬，§0 改判出關，見 §5。）
## 1. E1～E8 對照表

「存在」欄為 §12.3 具名測試（已依附錄 A.1 改為實際名稱）在 HEAD `c606a80` 的核對結果（以函式名稱比對，`linux_`／`windows_` 前綴視為同一測試）。「缺 N」計待合併分支上已存在者（HEAD 未見），不計已併入他測試者（附錄 A.4）；分支與位置見附錄 A。Run URL 來源為 §14.6 各 `m3-wpN-merge` 列（一次性分支 CI，合併前執行；Linux 與 Windows 在同一 run 內）。

| 出關 | 對應測試（§12.3） | 存在 | 狀態 | 兩平台 run URL |
|---|---|---|---|---|
| E1 Core／daemon 重啟可重接；輸出不依賴 parent | 25 項，例：`c8_a_core_kill_reattaches_same_attempt_same_generation`、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`、`s11_5_logs_survive_launcher_death` | 25／25 | 已交付（WP6、WP7（stub Core 版）、WP10（真 Core 版））。WP10 原缺 4 項於合併後存在（附錄 A.2）。規格列名的兩個 `_core_half` 測試皆存在，無 daemon 半邊缺口（2026-10-15 核對，§9）。 | WP6：https://github.com/hamanpaul/paulsha-thala/actions/runs/38171637701　WP7：https://github.com/hamanpaul/paulsha-thala/actions/runs/38340594964　WP10：r12 https://github.com/hamanpaul/paulsha-thala/actions/runs/38559174870（兩平台全綠，合併依據）；r11 https://github.com/hamanpaul/paulsha-thala/actions/runs/38553247209（兩平台全綠）；r13 https://github.com/hamanpaul/paulsha-thala/actions/runs/38561253868（Windows 綠、Linux 敗於 test-support clippy，590d14c 修）；r14 https://github.com/hamanpaul/paulsha-thala/actions/runs/38565162777（Linux 綠、Windows 僅敗已知間歇 s11_12_daemon_startup_inventory） |
| E2 model mismatch hard fail；provider 故障不拖垮無依賴 claim | 13 項，例：`c5_observed_model_mismatch_is_contract_violation`、`c6_executor_config_corruption_blocks_only_dependent_claim` | 13／13 | 已交付（WP8 adapter 層、WP10 Core 層）。WP10 原缺 10 項與 `c6_missing_cli_marks_doctor_other_harness_continues`（附錄 A.3-2）於合併後存在。Windows 間歇 `c6_1` 見附錄 A.6。 | WP8（adapter 層）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38195771069　WP1 無 merge 列，見 §9 feature 最終 CI　WP10：r12 https://github.com/hamanpaul/paulsha-thala/actions/runs/38559174870（兩平台全綠）；r11 https://github.com/hamanpaul/paulsha-thala/actions/runs/38553247209；r13 https://github.com/hamanpaul/paulsha-thala/actions/runs/38561253868；r14 https://github.com/hamanpaul/paulsha-thala/actions/runs/38565162777 |
| E3 `thala status` 的 agent／model 與實際可用性一致；discovery 0 付費呼叫 | 12 項＋`s17_2_*`八列，例：`s11_12_status_agents_equal_availability_table`、`s11_12_zero_paid_calls_argv_subset_of_command_table` | 12／12 | **已交付**（WP8 函式層；WP13 CLI 層於 `m3-wp13-merge` 合併）。WP13 原缺 2 項（`s11_12_declared_model_without_observation_is_labelled_unverified`、`s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch`）於合併後存在（附錄 A.2）。實機 `thala status` 輸出未在 M3 驗收（§5）。 | WP8：https://github.com/hamanpaul/paulsha-thala/actions/runs/38195771069　WP13：r10 https://github.com/hamanpaul/paulsha-thala/actions/runs/38588044899（兩平台全綠，一次性分支最終）；r8 https://github.com/hamanpaul/paulsha-thala/actions/runs/38573899593（Windows 全綠、Linux 因 runner 磁碟失敗）；r7 https://github.com/hamanpaul/paulsha-thala/actions/runs/38571431947（Windows 全綠、Linux 因 runner 磁碟失敗） |
| E4 skill 清單正確；新增 skill 後下一 job 不重啟即可見；每 job 有實際 skill 使用紀錄 | 14 項，例：`s9_6_1_status_skill_list_equals_directory`、`s9_4_excluded_files_never_materialized`；另需真實 harness 證據 | 14／14（fake 管線）；真實 harness 證據 2 組（codex、claude，各一組真實 job，見 §5） | **已完成（Linux 實機）**。codex（`j-6e8b441663975b93@1`）與 claude（`j-54970347a9887a3f@1`）各一組，五項逐一對應見 §5；claude 首次嘗試（`j-a5da93b20707898a@1`）因 job HOME 位於 `.claude/` 目錄下被 Claude Code 拒寫而 contract_violation，已處置（§5）。fake 管線 14／14 項存在（附錄 A.2；1 項併入他測試不另計，附錄 A.4）。Windows 真 harness 未執行，列 M4。 | WP9（fake 管線）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38197388981　WP10（fake 管線）：r12 https://github.com/hamanpaul/paulsha-thala/actions/runs/38559174870　真實證據：2026-10-15，Linux／WSL2，明細見 §5 |
| E5 Windows Job Object／Linux process group 行為 | 5 項（改名後）：`linux_s11_2_process_group_kill_reaches_grandchildren`、`linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed`、`linux_s11_2_daemon_pty_death_does_not_hup_detached_job`、`s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name`、`windows_s11_2_terminate_job_object_clears_child_tree` | 5／5 | 已存在於 HEAD。原列 `s11_2_linux_daemon_kill_does_not_hup_job`、`s11_2_windows_job_object_contains_grandchildren` 依核對改為上列名稱（附錄 A.1），【待確認】已解。Windows 側採第一備援（§2） | WP6：https://github.com/hamanpaul/paulsha-thala/actions/runs/38171637701　WP3 第一備援（Windows）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38039298724 |
| E6 Unix socket／Named Pipe query＋cursor 補漏 | 9 項（全部） | 9／9 | 已交付 | WP11：https://github.com/hamanpaul/paulsha-thala/actions/runs/38199019794 |
| E7 builder 不能自行換 branch 或另開未登記 worktree | 6 項，例：`e7_uid_builder_cannot_write_refs_or_worktree_metadata`、`e7_builder_branch_switch_is_branch_mutation`、`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated`、`e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`、`e7_builder_seed_metadata_edit_is_input_mutation`、`e7_readonly_job_detached_head_is_not_violation` | 6／6 | 已交付（WP12a 的 UID 布局、WP12b 的刪除序列與收取時一致判定）。6 項名稱於合併後 HEAD 皆存在；`linux_e7_uid_*` 為 root 測試（`#[ignore]`，由 CI root 步驟執行）。同 UID 模式為契約降級，E7 結論只到「收取時一致」（§6）。 | WP12a（UID 布局部分）：https://github.com/hamanpaul/paulsha-thala/actions/runs/38186192774　WP12b：r14 https://github.com/hamanpaul/paulsha-thala/actions/runs/38573889778（兩平台全綠，合併依據）；r13 https://github.com/hamanpaul/paulsha-thala/actions/runs/38569879534（Windows 首次全綠，Linux 因 runner 磁碟 ENOSPC 失敗） |
| E8 canonical skills 補齊（七項登記，§9.7） | `s9_2_canonical_skill_pinned_copy_matches_manifest`、`s9_7_thin_skill_vendored_content_pinned_across_source_update`，加實機登記驗收紀錄（四項） | 2／2 | **已完成（Linux 實機；Windows 以 CI 固定副本為證）**。依 §9.7 四條件逐條（2026-10-15）：(1) 存在——成立：清單 9 個 entry（對應七項登記）皆有登記方式、來源、版本與按平台分列的 digest（第 4 項 `thala-usage` 已於 2026-10-15 補入）；(2) 格式有效——成立（Linux 實機）：owner canonical store `$HOME/.agents/skills` 執行 `thala refresh --skills` 後，清單 9 個 entry 皆 Valid、無 `SkillInvalidReason`；(3) digest 可固定——成立（Linux 實機）：連續兩次掃描的 entry digest 相同，且等於清單 `digest_linux`；Windows 側由 CI `s9_2` 固定副本比對；(4) 執行內容受 pin——成立（`s9_7` 測試通過；`thala-usage` 無外部 command／prompt，內容全在 entry 內）。Windows 實機未執行（本次只跑 Linux／WSL2）。 | WP9：https://github.com/hamanpaul/paulsha-thala/actions/runs/38197388981　實機：2026-10-15，Linux／WSL2，明細見 §3 |

## 2. Windows spike 決策（§6.6.3）

- 五條 spike 測試在 windows-latest 實測（§14.6 `m3-wp3-spike`）：BootId 穩定、Named Pipe 往返、wrapper 自我 assign、pwsh 版本與原生退出碼保真四條通過。
- 第一條 `spike_windows_job_object_reopen_by_name_after_creator_exit` 未通過：建立者與 wrapper 都退出、Job Object 內仍有 process 時，`OpenJobObjectW` 回 ERROR_FILE_NOT_FOUND（run `38037424668`）。
- **決策**：依 §6.6.3 (b) 採預先授權的第一備援。wrapper 以可繼承旗標持有 Job Object handle，spawn shell 時由 shell 繼承，使 job 內 process 持有 handle、名稱隨 job 存續；另加「wrapper 先被殺」變體。由 `m3-windows-job-fallback` 實作（merge `c730855`），windows-latest 驗證通過（run `38039298724`：重開、wrapper 先被殺變體、全部結束後名稱消失皆綠；名稱消失檢查以輪詢判定）。
- (c) 未觸發，未採用任何非 Job Object 方案。
- E5 的「只有 Job Object 方案算數」由第一備援滿足（Windows 側 `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` 存在）。

## 3. E8 七項登記清單（§9.7）

來源：`crates/thala-daemon/tests/fixtures/canonical-skills.json`（schema 1，7 項，對應 9 個 entry 名稱）。實機驗收紀錄見本節末（2026-10-15）。

| # | 計畫項 | 登記方式（清單） | 清單狀態 | 實機驗收（(2) 格式有效、(3) 連續掃描一致） |
|---|---|---|---|---|
| 1 | OpenSpec-oriented workflow | custom-skill（`openspec-workflow`，來源為 custom-skills repo，commit 已記） | registered；digest（Linux／Windows）皆有值 | Valid（`openspec-workflow`）；實機 digest 與 `digest_linux` 相符 |
| 2 | Superpowers-equivalent 規劃／實作 | symlink（`superpowers`：brainstorming、writing-plans、executing-plans、test-driven-development；版本 6.4.1） | registered | Valid（`brainstorming`、`writing-plans`、`executing-plans`、`test-driven-development` 皆 Valid）；實機 digest 皆與 `digest_linux` 相符 |
| 3 | paulsha-conventions | symlink（`paulsha-conventions-preflight`） | registered | Valid（`preflight-ci`）；實機 digest 與 `digest_linux` 相符 |
| 4 | Thala usage | 薄 skill（`thala-usage`，內容全在 entry 內；來源 `$HOME/.agents/skills/thala-usage`，版本：repo commit 80aae22、2026-10-15） | **registered**；`digest_linux` = `digest_windows` = `d74a6ecf812285a5a84805890eb648f4555c6d84d7edebf87fb5503b70bd36ff`（單檔 SKILL.md，無執行位，兩平台相同） | Valid（`thala-usage`）；實機 digest 與 `digest_linux` 相符 |
| 5 | adversarial review | custom-skill（`adversarial-review`） | registered | Valid（`adversarial-review`）；實機 digest 與 `digest_linux` 相符 |
| 6 | preflight-ci | shared-entry（與第 3 項共用 conventions entry） | registered | Valid（與第 3 項同一 entry `preflight-ci`）；實機 digest 與 `digest_linux` 相符 |
| 7 | JEV／System One access | existing-installation（`typesafe-ai`） | registered | Valid（`typesafe-ai`）；實機 digest 與 `digest_linux` 相符 |

- 第 4 項已交付（2026-10-15）：清單與固定副本（`crates/thala-daemon/tests/fixtures/canonical-skills/thala-usage/`）已登記，`s9_2_canonical_skill_pinned_copy_matches_manifest` 通過。digest 以 `inspect_skill_directory` 掃描固定副本計算。E8 實機驗收（(2)(3)）已於下方紀錄完成。
- (4) 執行內容受 pin：`s9_7_thin_skill_vendored_content_pinned_across_source_update`（HEAD 有 `linux_`、`windows_` 兩版）存在，WP9 合併 CI 通過。
- 固定副本含可執行腳本：`crates/thala-daemon/tests/fixtures/canonical-skills/preflight-ci/scripts/preflight.sh` 在 git index 為 100755（已核對）。

### 實機驗收紀錄（2026-10-15，Linux／WSL2）

- 執行環境：`cargo build -p thala-daemon --features test-support` 建置之 `target/debug/thala`（worktree 分支 `wt/m3-core/m3-thala-usage`）。設定檔為暫存設定，只有 `skills_root` 指向 owner 實際 canonical store `$HOME/.agents/skills`（唯讀掃描，未修改其中任何檔案）；`state_dir`、`state_db`、`runtime_root`、`skill_cache_root` 等皆指向暫存目錄，未碰真實設定檔、`$HOME/.local/state`、`$HOME/.cache`。未啟動 daemon；monitor 未起，`status` 走 SQLite 唯讀 fallback。驗收後暫存目錄已刪除。
- 本紀錄為 thala-usage SKILL.md 修正（5 處審查修正，canonical store 與固定副本已同步）後的重跑；清單 `thala-usage` digest 已改為 `d74a6ecf812285a5a84805890eb648f4555c6d84d7edebf87fb5503b70bd36ff`。修正前的舊紀錄（thala-usage 舊 digest `5a75cdf3…`、舊 list digest `bf280114…`）已由本紀錄取代。
- 命令與退出碼：`thala --config <cfg> refresh --skills` 第一次（2026-10-15T09:40:52+08:00 起，退出 0，skill 數量 116）→ `thala --config <cfg> status --json`（退出 0）→ `thala --config <cfg> refresh --skills` 第二次（2026-10-15T09:41:23+08:00 起，退出 0）→ `thala --config <cfg> status --json`（退出 0）。
- store 掃描統計：canonical store 共 116 個 entry，Valid 100、Invalid 16（原因類別：symlink 目標不存在 12、缺 SKILL.md 2、symlink 指向 skill 目錄外 1、名稱與目錄不一致 1）。Invalid 的 entry 皆不在登記清單內，清單 9 個 entry 全部 Valid。
- 連續兩次掃描：list digest 皆為 `e310e208ded872cfb7e5d55f8f197a4c3915a38febccef230db3bf0d5b47a363`；各 entry digest 兩次完全相同。
- 與清單比對（Linux，`digest_linux`）：

| entry | 狀態 | 實機 digest | 兩次掃描 | 與清單 `digest_linux` |
|---|---|---|---|---|
| `adversarial-review` | Valid | `18ec53c544181a2ce41909b6ff330d2c642e2fcf30d1bc024e7844f8095d3b6a` | 相同 | 相符 |
| `brainstorming` | Valid | `0e3e5cb41d93f0ac7668c8622db9eb48afa30de18718b7ce244374bb230733b7` | 相同 | 相符 |
| `executing-plans` | Valid | `d25d9dbe4727f0b23ab694d18e46630b2fa97a5184c82845881400525e18b368` | 相同 | 相符 |
| `openspec-workflow` | Valid | `aacefdc1e035895339bc0fdaecc529803bf1ede6d7e07cac0e8edd77b85fad97` | 相同 | 相符 |
| `preflight-ci` | Valid | `81952188d2501ee91b1e9b0bad63b9c6072cce5d404a1a520b72a8ac19b2c7c0` | 相同 | 相符 |
| `test-driven-development` | Valid | `5cc997173f7f89944c827fc90d00e61381f8a2a530db2cb023eeb046c7f63383` | 相同 | 相符 |
| `thala-usage` | Valid | `d74a6ecf812285a5a84805890eb648f4555c6d84d7edebf87fb5503b70bd36ff` | 相同 | 相符 |
| `typesafe-ai` | Valid | `9ba57c04aaacb2b773cbe439de68863fff33ccc9608cce928e48972abb89d38c` | 相同 | 相符 |
| `writing-plans` | Valid | `852f4e8fdaa0093b425806e581a24a1c96810a9916c52562eb2a0d156d32afa1` | 相同 | 相符 |

- 結論：(2) 格式有效成立、(3) digest 可固定成立（Linux 實機）。實機 `thala-usage` digest 與修正後清單值一致，清單未再更動。Windows 實機未執行。

## 4. §14.5 owner 政策項狀態

| # | 政策項 | 狀態 | 出處 |
|---|---|---|---|
| 1 | 憑證檔複製（codex、claude） | owner 已裁決。出貨表 `credential_files` 已列：codex `.codex/auth.json`、claude `.claude/.credentials.json`。claude 只在 OS keychain 時改指向並記 doctor `CredentialNotCopied`；keychain 的實機查明：M3 未執行實機驗收，交 M4 | §14.5 第 1 項；§8.2；§14.6 `m3-wp8-merge` |
| 2 | agy 是否納入派工 | owner 已裁決：只 discover。出貨表 `dispatch_enabled=false` | §14.5 第 2 項 |
| 3 | 同 UID opt-in 與 UID 分離部署 | owner 已裁決：允許 opt-in，`ship_required` 的 evidence 不採同 UID 結果，M3 不 ship。`Authorization.same_uid_opt_in` 與派工、launch 重查的程式位置已 grep 核對（未逐行驗證） | §14.5 第 3 項；§14.6 `m3-owner-1010-wp1`、`m3-threat-a2-wp1` (1) |
| 4 | canonical skills 交付方式 | owner 已裁決：登記既有安裝。清單 7／7 registered；Thala usage 已於 2026-10-15 實機確認 Valid（§3） | §14.5 第 4 項；§9.7 |
| 5 | 人工解除「未機械確認退出」的派工禁止 | 編排者暫定，待 owner 複核。M3 不提供人工解除旗標（`--accept-overlap-risk` 已自規格刪除）；`thala doctor --confirm-absent` 只重查程序樹、不寫列 | §14.5 第 5 項；§14.6 `m3-threat-a2-wp1` (3)、`m3-threat-a2-0004` (1) |
| 6 | #1302 與 E7 的保證強度 | owner 已裁決：威脅模型 A（§1.0）。WP6 的受信任 runner 已合併；WP12b 已合併（`m3-wp12b-merge`）；E7 在同 UID 模式下為收取時一致（§6） | §14.5 第 6 項；§14.6 `m3-owner-1010-wp1` |
| 7 | 其他契約變更暫定（Q-02、Q-29、Q-43、Q-44、Q-46～Q-49） | 編排者暫定，依暫定實作；owner 未複核 | §14.5 第 7 項 |
| 8 | 範圍：本機 Merge、V8、E0 劇本延至 M4 | 已延後。`Merge` 等仍回 `m2-not-implemented` | §14.5 第 8 項；§7.10 |
| 9 | gate 定義檔與 runner 格式；unsafe 政策 | 編排者預設。WP6 已合併（`.thala/gates/<id>.json`、`runner=cargo-test`／`runner=worktree-exec`；daemon crate `unsafe_code="deny"`） | §14.5 第 9 項；§14.6 `m3-wp6-merge` |
| 10 | 允許使用的 model 清單 | 沿用 owner 10-08 裁決。harness JSON 與裁決一致：codex `gpt-6-luna`、`gpt-6-astra`；claude `claude-haiku-5-5`、`claude-sonnet-5-5` | §14.5 第 10 項 |
| 11 | M1 對 Blocked 類失敗的過濾 | 不改 M1；M3 不合成 Blocked 類失敗，維持 M1 行為 | §14.5 第 11 項；§13.6 |
| 12 | E4 真實 harness 出關門檻（Q-54） | 編排者暫定，待 owner 複核（fail-closed）。已滿足：2026-10-15 codex、claude 各一組 Linux 實機真實 job 證據（§5） | §14.5 第 12 項；§12.3 E4 列 |

## 5. E4 真實 harness 證據（已完成，Linux 實機）

2026-10-15，WSL2（Linux 6.6 WSL2 核心）、非 root、同 UID 模式（`same_uid_execution_enabled=true`，claim 授權 `same_uid_opt_in`，`isolation=same_uid_opt_in`）。二進位為 `7f8007f`（prompt Skills 段、collect 去除回報鍵、GitTargetTip 初始 seed）；之後的產品程式碼差異只有 `bd5a736` 的 GitTargetTip 每 tick 同步與本次的出貨表。harness 版本：codex-cli 0.161.0、Claude Code 2.1.300；`thala status` 兩個 harness 皆 `cli_present=true`、`login=logged_in`。

**環境**：設定檔為暫存目錄內的設定，只有 `skills_root` 指向 owner 實際 canonical store（`$HOME/.agents/skills`，唯讀掃描）；`state_dir`、`state_db`、`runtime_root`、job HOME 等皆在暫存目錄。驗收後暫存目錄已依規定清除。帳號識別、nonce 與 process 識別未入 repo。

**五項證據**（第 1～4 項每個 harness 一組；第 5 項的 status 清單兩個 harness 皆有，「新增 skill 後下一 job 可見」屬 Core 端 pinned 清單行為、與 harness 無關，以 claude job 實證）：

| 項目 | codex | claude |
|---|---|---|
| 出貨表值 | `materialized_directory`／`true`；`launch_argv` 含 `--sandbox workspace-write` | `materialized_directory`／`true`；`launch_argv` 含 `--permission-mode acceptEdits --add-dir {skills}` |
| materialized＝skills_after，且 `skill_list_digest` 等於 pinned 快照 | pinned `e310e208ded872cfb7e5d55f8f197a4c3915a38febccef230db3bf0d5b47a363`（seq 5）；skills_after 100＝pinned 100 | pinned `7442f46fa111ab102ee7e90078c54974dba74237a98f63b1f396ddaa80df1b8d`（探針加入後，seq 48）；skills_after 101＝pinned 101 |
| `used_skills_json` | `[["thala-usage","d74a6ecf812285a5a84805890eb648f4555c6d84d7edebf87fb5503b70bd36ff"]]`；payload 頂層 `skill_usage_reported=true`；stdout 有 3 次對掛載目錄 `thala-usage/SKILL.md` 的 `command_execution`（讀檔） | `[["thala-usage","d74a6ecf812285a5a84805890eb648f4555c6d84d7edebf87fb5503b70bd36ff"]]`；`skill_usage_reported=true`；Read 工具讀取 SKILL.md 一次 |
| job id／attempt／harness | `j-6e8b441663975b93`／1／codex（stage planning，persona planner） | `j-54970347a9887a3f`／1／claude（stage planning，persona planner） |
| 選定／觀測 model | gpt-6-luna／gpt-6-luna | claude-sonnet-5-5／claude-sonnet-5-5 |
| launched（UTC） | 2026-10-15 03:15:28Z | 2026-10-15 03:19:54Z |
| exit／outcome | exit 0；`completed`／`applied` | exit 0；`completed`／`applied` |

**`thala status` 與 skill 清單**：`thala status` 讀取 agent 清單（兩個 harness 皆 cli_present、logged_in，version 如上）與 skill 清單（canonical store 116 entry，Valid 100、Invalid 16；原因類別同 §3）。**探針驗證**：於 canonical store 暫時加入一個探針 skill，執行 `thala refresh --skills`（116→117 entry）後，下一個 claude job 的 pinned 清單 digest 由 `e310e208…` 變為 `7442f46f…`，掛載數 100→101 且含探針；即「新增 skill 後下一 job 不重啟即可見」成立。探針 skill 已於驗收後自 canonical store 移除（編排者確認，移除後 canonical store 回到驗收前內容）。規格 F-S2 的自動掃描時機另由 `s9_6_1_new_skill_visible_to_next_job_without_restart_core_half` 覆蓋；實機探針以手動 refresh 觸發，只證明不重啟可見。

**claude 首次嘗試（`j-a5da93b20707898a@1`，失敗）**：Read 工具讀取 SKILL.md、Write 嘗試寫入 `payload.json`（內容正確），但 Claude Code 以「sensitive file」拒絕寫入，原因是 job HOME 位於 `.claude/` 目錄下；outcome `failed`／`contract_violation`，`used_skills=[]`。**處置**：將 job HOME 移至不含 `.claude` 路徑段的位置後重跑（即上表 `j-54970347a9887a3f@1`，completed）。這是部署約束而非產品缺陷，列為 M4 部署約束（§7 第 32 項），並已寫入規格 §14.6 m3-e4-prep-rulings (d)。

**實跑中發現並修正的缺口**（皆為 `m3-e4-prep` 既有修正，本輪未再改產品邏輯）：(1) prompt 未交付 skill 掛載位置與回報格式（已修）；(2) 回報鍵與 Plan 的 `deny_unknown_fields` 互斥（已修）；(3) 生產無 GitTargetTip 寫入者，submit 後永遠受阻（已修：初始 seed，之後每 tick 同步）；(4) 出貨表 `skill_support`、`skill_usage_reporting` 與 `launch_argv` 權限旗標需依實證更新（本輪已更新，見 §14.6 m3-e4-prep-rulings (d)）。

**二進位 commit**：實跑 binary 由 `7f8007f` 建置。之後的產品程式碼差異為：`bd5a736` 的 GitTargetTip 每 tick 同步；本次提交的出貨表、Core 對已結案 claim 釋放無法讀 tip 狀態（`TargetTipWatch.unreadable`）、測試 fixture 宣告對齊（見 §10）。

假 harness 測試（`s9_6_1_*`、`s9_4_*` 等）只證明管線，不計入真實證據。

## 6. isolation level（§0.5-33）

- **同 UID 模式**（`same_uid_execution_enabled=true` 且 claim 授權 `same_uid_opt_in`）：結果標 `isolation = same_uid_opt_in`。E7 的契約降級為「收取時一致」，不再保證 builder 不能自行換 branch（§0.5-33、§1.0）。`ship_required` gate 的 evidence 不採同 UID 結果（§6.9.2）。M3 不 ship。
- **UID 分離模式**：僅 Linux root、git 布局合格且設定 persona 與 core UID 時啟用。共用 refs、`worktrees/` 登記、config、hooks 由權限保護（§6.9.1）。CI 以 root 步驟執行 `#[ignore]` 測試（共 23 處）驗證。
- M3 dogfood 環境（WSL2、非 root）為同 UID 模式，E7 結論只能到「收取時一致」。

## 7. owner 知悉事項

1. **`m3-wp7-followup` 已於 2026-10-14 合併（`m3-wp7-followup-merge`）**：合併前 `checkout_for_job` 對 CurrentCandidate 輸入回傳 candidate ref 名稱，而非 commit，reviewer、gate 等 job 無法正確 launch；合併後以 candidate 的 live ref 解析出的 commit checkout。daemon 對已收取但無退出列的 job 補寫退出列（同 instance 為 `tree_exited`，跨 epoch 為 `runtime_instance_changed`）也在該包。（`m3-wp12b-r6-rulings` (1)(a)(b)；`m3-wp7-followup-r2-rulings` (a)(c)）
2. **C5 放寬（codex 身分來源）**：codex 的 observed model 改取 harness 寫入的 rollout 檔（經 stdout 的 `thread.started.thread_id` 連結），不是 stdout；payload 自報 model 仍忽略。claude 改用 `stream-json` 的 `assistant` 事件。待 owner 覆核。（`m3-wp8-r1-rulings` (a)(b)；`m3-wp8-merge` 後續 (2)）
3. **prompt 經 stdin**：出貨表改為 stdin 交付（codex 以 `-`、claude 無 prompt 參數），`{prompt}` 展開為路徑，`dispatch_enabled` 表不得含 `{prompt}`。wrapper 以唯讀 handle 開啟 `prompt.md` 作為 harness 的 stdin（`crates/thala-daemon/src/wrapper.rs` 已見）。（`m3-wp8-r4-rulings` (a)(b)）
4. **`within_allowed_scope` 在 M3 恆為 true**：`Spec.scope` 為自然語言，不做機械判定；範圍保證來自收取時既有檢查與 gate、reviewer stage。（`m3-wp10-r1-rulings` (a)）
5. **M1／M2 推導新增 builder 產出者規則**：SatisfyUntilDone 或 CrossValidation、無 candidate、有 Missing 驗收標準時，builder 為產出者；`CandidateNotRetained` 計為 builder 的一次失敗並計入 retry。M1 §6.5 與 M2 §6.4（第 4 段 `find_producers`）的字面未改，需 owner 同意。（`m3-wp10-r6-rulings` (a)(b)、`m3-wp12b-r6-rulings` (c)；規格 §13.2 第 15 列、§13.6）
6. **store busy 重試期限（已於 WP10 合併實作）**：裁決為無進度期限，以 `PRAGMA data_version` 觀察其他連線的提交，連續 120 秒無任何提交才回 BUSY，總上限 600 秒，取代 30 秒期限（`m3-wp10-int-rulings` (a)、`m3-wp10-r7-rulings` (g)）。`crates/thala-store/src/write.rs` 已見 `IMMEDIATE_STALL_TIMEOUT`（120 秒）與 `IMMEDIATE_MAX_WAIT`（600 秒）常數。
7. **root 退回缺具體原因**：root 執行但 git 布局不合格時退回同 UID 模式，doctor 只寫 `UidSeparationUnavailable`，未指出具體原因（例如缺 `.git/worktrees`）。補具體原因與全新 repo 布局初始化列為 M4 thala-init。（`m3-wp7-merge` 後續 (3)）
8. **runtime_root 單 daemon 獨佔**：`<runtime_root>/runtime.lock`，`thala-daemon.rs` 已見實作。（`m3-wp7-r14-rulings`）
9. **原子寫入暫存檔名**：`<name>.<pid>.<sequence>.tmp`，`envelope_io.rs` 已見實作；crash 留下的暫存檔不自動清除、不被讀取。`envelope_io.rs` 另有寫入時清除舊式固定名 `<name>.tmp` 的處理，與「不自動清除」的描述範圍不同（【待確認】）。（`m3-wp7-r12-rulings` (a)；`m3-wp7-merge` 後續 (2)）
10. **同 UID 模式的 E7 降級與 E4 門檻的 fail-closed 暫定**：見 §6 與 §4 第 12 項，需 owner 覆核。
11. **`thala` CLI 與 `thala-core`**：`thala-core` 與 `thala` CLI（`crates/thala-daemon/src/bin/thala.rs`）均已合併（WP10、WP13）。README CLI 段落已依 `cli.rs` 的 clap 定義逐項核對（R-16，2026-10-14，見 README「thala 子命令」）。
12. **E4 的 skill 能力已查明**（2026-10-15，§5）：codex、claude 依實機 job 實證宣告 `materialized_directory`／`skill_usage_reporting=true`，出貨表已更新（§14.6 `m3-e4-prep-rulings` (d)）。
13. **§12.3 測試缺項**：已依唯讀核對結論重分類（附錄 A）。規格 §12.3 的測試名稱已改為實際名稱並逐處標示「（核對 2026-10-13）」；規格 §12.1 無舊名、未改動。真缺見附錄 A.3。
14. **候選輸入的 checkout 與退出列補寫**（已合併，見第 1 項）：candidate 的 commit 以 live ref 解析；解析失敗計入 worktree add 的三次上限，第三次後不再呼叫 git。（`m3-wp7-followup-r2-rulings` (a)）
15. **三次上限為 process 全域計數**：worktree add 與 candidate ref 解析失敗的三次上限計數為 process 全域，daemon 重啟才重置，與既有 worktree add 上限一致（已知限制）。（`m3-wp7-followup-merge`）
16. **`git_operations.ship_candidate_id` pending 期間為 NULL**：ID 由 immutable 請求欄位（source、target、strategy）決定性重建，結果側 FK 成立；M3 已知限制，M4 評估 DDL 調整。（`m3-wp10-r11-rulings` (g)）
17. **legacy pending 寬限與固定寬限**：無 sidecar 的 legacy pending git 操作寬限自首次觀察起算；寬限為 Core 固定 120 秒，無設定欄位（`git_operation_grace_secs` 名稱改為「120 秒固定寬限」，寫入 §7.10）。（`m3-wp10-r11-rulings` (g)(h)）
18. **已收取 job 不算 worktree 參照**：worktree 刪除條件 (4) 的參照掃描排除 `Terminal { collected: true }` 的 job；store 的 candidate_input 與 ship source 兩段 SQL 同步排除。M2 §10.2 條件 (4) 的文字以此為準，M3 §10.2 同步改寫。（`m3-wp12b-r9-rulings` (a)；`m3-wp12b-r10-rulings` (a)）
19. **F-T1 已刪除**：§22 的 F-T1 列依第 74 條刪除（第 22 條已註明）。（`m3-wp10-r1-rulings` (b)；`m3-wp10-r10-rulings` (1)）
20. **核准問答契約綁定解決候選 R**（`m3-wp10-r16-rulings` (a)）：`ConflictScopeNeedsApproval` 攜帶 S0 與 R 的 candidate identity，`answer_requests` 記錄同一組；消費時 R 不符即回 `AnswerNotApplicable` 並以新 R 重新提問，舊 Approve 不再重綁到新 R。CLI `decide` 原樣傳遞問題所帶的 R，不自行挑選（WP13 已合併）。
21. **物件存在查詢的嚴格型別**（`m3-wp10-r15-rulings` (3)）：以原始物件 id 查 `cat-file --batch-check`，只有明確 missing 才為 false，其他錯誤保留 Err 重試；型別須為 commit，annotated tag 須先 peel 後再判定型別。
22. **二進位衝突判定順序**（`m3-wp10-r16-rulings` (b)）：先解析 `merge-tree --write-tree` 的衝突訊息，再查三方輸入（base／source／target）blob 是否為二進位，再查屬性（`merge=binary`、`-merge`、`-text`，以 target 固定的 `check-attr` 取得），最後才進 marker 解析。
23. **Windows 原子替換重試 5 秒**：`crates/thala-daemon/src/platform/windows.rs` 的 `REPLACE_TRANSIENT_RETRY_LIMIT` 為 5 秒，暫態拒絕（其他 writer／reader 持有目標或暫存檔）在預算內以 1 ms 起算倍增退避重試。
24. **daemon 清殘留 core-stop（已於 WP12b 完成）**：`core-stop` 旗標檔為 Core 的協作停止訊號。目前產品端的 `spawn_core` 不清除殘留旗標（只有測試 helper 清），下一代 Core 會因殘留旗標立即退出、沒有 tick（`m3-wp12b-r12-rulings`）。WP12b 已改為 spawn Core 前刪除殘留旗標（`m3-wp12b-merge` 的 daemon 項；產品變更見 WP12b 合併 commit `deff0de`）。
25. **Windows 不得以 System32 bash 當 `Shell::Bash`（m3-wp12b-r14）**：Windows 上 `Shell::Bash` 只接受工具目錄（Git for Windows 的 `usr/bin/bash.exe`／`bin/bash.exe`）解析出的 bash；找不到則 launch 以 `config_invalid` 拒絕並寫 doctor「Windows 無可用 bash」，不靜默。`C:\Windows\System32\bash.exe` 是 WSL 啟動器，runner 無 WSL 發行版時子行程靜默失敗。
26. **真流程 fixture 的 gate 必須 `runner=cargo-test` 才綁 BuildId（m3-wp12b-merge）**：缺此行的 gate 永不綁 BuildId，為 s17f_6 停滯的根因。
27. **真流程 fixture 必設 `exec_count_dir`（m3-wp12b-r8）**：fake harness 的全域 `THALA_FAKE_EXEC_COUNT` 退路在多 job 共計時會誤判重跑，不得作為真流程 fixture 的計數依據。
28. **候選參照的已收取例外**：已收取 job 不算 candidate 參照（見第 18 項，含跨 claim SQL；m3-wp12b-r9、r10）。
29. **status 的 F-R3 收取前狀態**：F-R3「exit 一定有」以 store `process_tree_exits` 列為準；status 在收取前顯示 durable Launched（§8.7）。（`m3-wp13-merge`）
30. **decide 的 R 綁定**：`thala decide` 形狀預檢失敗退出碼 3 且不寫列；原樣帶問題所綁解決候選 R，CLI 無任何可改寫 R 的輸入（承接第 20 項；`m3-wp13-merge`）。
31. **Windows 盤點環境失敗**：盤點環境建構失敗時 `refresh` 退出碼 4「盤點環境不可用」，daemon 定期盤點保留上次快照，不吞成空快照（`m3-wp13-merge`）。

32. **E4 實跑部署約束（2026-10-15，§14.6 m3-e4-prep-rulings (d)）**：(a) job HOME 不得位於 `.claude/` 目錄下，Claude Code 視為敏感路徑拒寫（M4 部署時固定 job HOME 路徑）；(b) daemon 執行中若二進位被重建，`/proc/self/exe` 變為 (deleted)，wrapper spawn 得 ENOENT（M4 以固定 image 即免，本機實跑需使用固定副本）；(c) 執行中勿重建二進位。
33. **`retry_limit` 語意**：為允許的 attempt 總數（含首次）；0 表示該 stage 不可執行（不得派工）。README 與 §10.7.2 submit 說明已註明（§14.6 m3-e4-prep-rulings (d)）。
34. **repo 不比對（已接受風險）**：`tip()` 忽略 repo，submit 與同步皆不比對 `claim.repo`；M3 的 daemon 只服務 `repo_dir` 單一 repo（DaemonConfig 無 repo id）。M3 決定列為已接受風險（2026-10-15 Sonnet 複審，編排者裁決），多 repo 支援列 M4（§8 第 15 項）。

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
10. E4 真實 harness 證據已於 2026-10-15 以 Linux 實機取得（§5）；Windows 真 harness 實跑仍屬 M4（第 13 項）。
11. ship ref（`refs/thala/ship/<ship_candidate_id>`）回收需新 DDL 與操作型別（WP10 已知限制，見附錄 A.6）。
12. Windows 間歇 `s11_12_daemon_startup_inventory`（WP7／WP8 測試，見附錄 A.6）。
13. **Windows 真 harness 實跑與容器內實跑**：E4 實機證據僅 Linux／WSL2；Windows 真 harness 與容器內實跑交 M4。
14. **GitTargetTip 與 live 對帳**：GitTargetTip 已改每 tick 以 live tip 同步（`bd5a736`，§14.6 m3-e4-prep-rulings (c)）；合併後 ship／merge queue 的 live 對帳仍屬 M4 V8。Core 的無法讀 tip 狀態在 claim 結案後於下一 tick 釋放。
15. **skill 使用的機械觀測**：M3 的 skill 使用回報為 harness 自報（payload `used_skills`）；M4 改以解析 tool 事件機械觀測實際讀取的 skill。多 repo 支援（含 repo id 與 `claim.repo` 比對，已接受風險見 §7 第 34 項）同列 M4。

## 9. 證據 URL 與待確認清單

**證據 URL（原待填）**
- WP13 已合併（`m3-wp13-merge`，2026-10-14）：E3 相關 run URL 已填（§1，r10、r8、r7），E3 列標為已交付。
- E4 修正包（prompt Skills 段、collect 去除回報鍵、GitTargetTip 每 tick 同步、出貨表更新、本報告；一次性分支 CI r4 run 38681606669 兩平台全綠）合併至 `feature/m3-core`（merge `a5aa78a`）後的 feature 最終 CI：https://github.com/hamanpaul/paulsha-thala/actions/runs/38684635153，Linux＋Windows 全綠（2026-10-15）。
- 無 `m3-wpN-merge` 列的 WP0、WP1、WP2、WP4、WP5：以 feature 最終 CI 為證。目前最新證據為 feature `deff0de`（WP10＋WP12b 合併）run `38579280031`（兩平台全綠）。WP13 合併後 feature 最終 CI：feature `795c9ab`（WP10＋WP12b＋WP13 全部合併，run https://github.com/hamanpaul/paulsha-thala/actions/runs/38597784992，Linux＋Windows 全綠）。E8 thala-usage 合併後 feature `b895612` run https://github.com/hamanpaul/paulsha-thala/actions/runs/38667499429，Linux＋Windows 全綠；之後只有本 docs-only 提交。

**未執行實機驗收（交 M4）**
- E4 實機證據已於 2026-10-15 補入（§5，codex 與 claude 各一組）；Windows 真 harness 實跑與容器內實跑交 M4。claude keychain 實機查明（§4 第 1 項）交 M4。E8 實機驗收紀錄見 §3。

**【待確認】**

- 缺項測試的歸屬與名稱：附錄 A 已依核對結論更新（WP10 合併後，附錄 A.2 的 WP10 缺項皆已存在）。待確認：（a）已解決：規格 §12.3 列名的兩個 `_core_half` 測試皆存在於 HEAD，規格 §12 未要求不帶後綴的 daemon 半邊（2026-10-15 唯讀核對）；（b）`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` 清理半邊的整合輪歸屬（WP10 或 WP12b）；（c）規格其他章節（§0.4、§1.3、§6.1.2、§6.6.3、§6.7.2、§7.4.2、§7.5、§9.4、§12.2、§15，共 20 行）仍含改名前的舊名，依本輪範圍（§12.1／§12.3）未改，待另行決定。
- 舊式 `<name>.tmp` 寫入時清除（`envelope_io.rs`）與「不自動清除」描述的範圍。
- M1 §6.5 與 M2 §6.4 規格文字修改的 owner 同意（§7 第 5 項）。
- claude keychain 指向方式的實機查明（交 M4）。codex、claude 的 skill 交付與使用回報能力已於 2026-10-15 查明（§5）。
- 探針 skill 已於 E4 驗收後移除（§5）。

## 10. 驗證

- naming lint：`cargo test -p thala-domain --test naming_lint` 結果 **19 passed; 0 failed**（第二輪，2026-10-13，以 `CARGO_TARGET_DIR` 指向暫存目錄編譯）。
- 第二輪以 `git grep` 核對 HEAD、待合併分支的 commit 與工作樹，並以唯讀 grep 核對主 repo 的 `lifecycle.rs`；未執行其他 cargo test，未啟動 daemon 或任何 thala 程式，未呼叫付費 API。
- 規格 §14.6 表格未動：`git diff -U0 -- docs/m3-spec.md | grep -c "^[-+]| m3-"` 結果為 0。
- 本文件與規格本文不含個人絕對路徑（R-21），新增文字已檢查無簡體字。
- 2026-10-15（E4 實機實跑與收尾）：`scripts/gates.sh "$PWD" all` → `ALL_GATES_OK`（fmt、clippy、test、windows、windows-clippy、domain-deps 皆 rc=0）；`cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` 無輸出；`cargo test -q -p thala-domain --test naming_lint` 結果 **19 passed**；`cargo test -q --no-fail-fast -p thala-daemon --features test-support` 全數通過（含新增 `e4_shipped_codex_and_claude_declare_materialized_skills_and_permission_flags`）。repo 內以個人絕對路徑前綴與使用者名稱做 grep（`docs`、`README.md`、`changelog.d`、`crates/thala-daemon/harness`、`crates/thala-daemon/tests/fixtures`），無輸出。
  - 測試調整：`tests/discovery.rs` 的 s8_2 期望 argv 同步新出貨值（claude 的 `--add-dir` 值為測試 skill 掛載路徑）；`tests/common/mod.rs` 的共用 `daemon_config` 將出貨 `skill_support`／`skill_usage_reporting` 還原為更新前的宣告（Unknown／false），因為啟用 `true` 後，未回報 `skill_usage_reported` 的既有 fixture 會判 ContractViolation（與 `harvest` 測試既有的 reporting 覆寫同一做法）；出貨值本身改由 `e4_shipped_*` 測試斷言。
  - Core 小修：`run_tick` 開頭以 open_claims 對 `TargetTipWatch.unreadable` 做 `retain`，已結案 claim 不再留存。集合為模組私有狀態，整合測試無法觀測，故只改碼、未加斷言。
- 2026-10-15（E8 實機驗收）：`cargo build -p thala-daemon --features test-support` 成功；`thala refresh --skills` 兩次與 `thala status --json` 兩次皆退出 0（明細見 §3）；`cargo test -q -p thala-domain --test naming_lint` 結果 **19 passed**；對 `docs`、`README.md`、`changelog.d`、`crates/thala-daemon/tests/fixtures` 以家目錄前綴與使用者名稱做 grep，無輸出。未改 `crates/`，未啟動 daemon，未 commit、未 push。
- 2026-10-14（WP10 合併後，docs worktree）：`git merge feature/m3-core` 產生 merge commit `a49e3c9`（無衝突）；`cargo test -q -p thala-domain --test naming_lint` 結果 **19 passed**。
- 2026-10-14（WP12b 合併後，docs worktree）：`git merge --no-edit feature/m3-core` 產生 merge commit `de1c07a`（無衝突）；`cargo test -q -p thala-domain --test naming_lint` 結果 **19 passed**。
- 2026-10-14（WP13 合併後，docs worktree）：`git merge --no-edit feature/m3-core` 產生 merge commit `91e5a70`（無衝突）；`cargo test -q -p thala-domain --test naming_lint` 結果 **19 passed**。README CLI 段落以 `cargo run -p thala-daemon --bin thala -- <子命令> --help` 逐項核對（見 README）。
- 本輪 docs 變更未 commit、未 push；`changelog.d/m3-core.md` 已在 HEAD `c606a80`（WP15 草稿 commit）內。
- **CI 基礎設施紀錄（2026-10-14）**：Linux runner 連續三次失敗（ENOSPC、ld SIGBUS）。修正為 `CARGO_INCREMENTAL=0`、Windows cross-check 前刪除 host debug 產物、dev profile debuginfo 改 `line-tables-only`（feature `99c4d11`／`722f27c`）。GitHub Actions 額度於 22:10 用盡；WP13 一次性分支最終 CI r10（`38588044899`）兩平台全綠。feature 最終 CI 待 WP13 合併後重跑（見 §9）。

## 附錄 A：§12.3 測試存在性核對（第二輪，2026-10-13）

**核對基準**：HEAD `c606a80`；其 `crates/` 與 `feature/m3-core`（`e7b8a2b`）相同。待合併分支以 commit 計：WP10 `wt/m3-core/m3-core-loop-harvest` 為 `69c9cbc`（工作樹另有未提交的 r8 修改，下列以「WP10 工作樹」註明）、WP12b `wt/m3-core/m3-worktree-cleanup` 為 `3030618`、WP13 `wt/m3-core/m3-cli-doctor` 為 `d8f8759`。比對方式：以測試函式名稱（整詞）對各 ref 的 `crates/` 做 `git grep`；位置為 repo 相對路徑與行號。

**原列 52 項的結論**：改名 9 項（A.1）、在待合併分支上已存在 40 項（A.2）、併入他測試 1 項（A.4）、真缺 2 項（A.3 的 2、3）。另 A.1 第 7 列（#1302 bootstrap）的 UID 版 (b) 斷言為真缺（A.3 的 1，已合併 WP6）。

### A.1 已改名（新名稱已存在）

| 原名（附錄 A 原列） | 實際名稱 | 位置（repo 相對路徑） |
|---|---|---|
| `c8_confirm_absent_with_expected_build_and_live_process_never_redispatches` | `c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half`（WP10） | `crates/thala-daemon/tests/harvest.rs:708`（69c9cbc） |
| `s9_6_1_new_skill_visible_to_next_job_without_restart` | `s9_6_1_new_skill_visible_to_next_job_without_restart_core_half`（WP10） | `crates/thala-daemon/tests/core_loop.rs:2327`（69c9cbc） |
| `s9_6_1_broken_skill_reported_not_swallowed` | `s9_6_1_broken_required_skill_is_reported_in_core_projection`（WP10） | `crates/thala-daemon/src/core_loop.rs:1388`（69c9cbc，src 內單元測試） |
| `c5_payload_self_reported_model_ignored_native_identity_used` | `c5_payload_self_reported_model_does_not_override_native_identity`（WP10） | `crates/thala-daemon/tests/c5.rs:172`（69c9cbc） |
| `s11_2_linux_daemon_kill_does_not_hup_job` | `linux_s11_2_daemon_pty_death_does_not_hup_detached_job`（HEAD） | `crates/thala-daemon/tests/process_tree.rs:1190` |
| `s11_2_windows_job_object_contains_grandchildren` | `windows_s11_2_terminate_job_object_clears_child_tree`（HEAD） | `crates/thala-daemon/tests/process_tree.rs:1475` |
| `c4_1302_uid_worktree_exec_bootstrap_via_argv_and_evidence_pipe` | `c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe`（HEAD；(b) 斷言未見，見 A.3-1） | `crates/thala-daemon/tests/uid.rs:592`（測試本體至 688 行；(a)、(c) 已見） |
| `c4_1302_cargo_test_args_forwarded_only_ignored_failure_is_fail` | 拆為 `c4_1302_cargo_test_args_forwarded_only_ignored_failure`＋`c4_1302_cargo_runner_forwards_ignored_test_arguments`（HEAD） | `crates/thala-daemon/tests/trust.rs:17`、`:1563` |
| `c4_1302_declared_local_but_external_program_executed_is_history_only` | 拆為 `c4_1302_uid_worktree_exec_rejects_external_symlink_entry`＋`c4_1302_cargo_test_rejects_external_compiler_artifact`（HEAD） | `crates/thala-daemon/tests/trust.rs:651`、`:688` |

- 非原列、但同屬 §7 第 13 項待確認的一項：`s11_2_daemon_sigterm_leaves_jobs_running`（規格 §12.3 E1）。Linux 為 `linux_s11_2_daemon_sigterm_leaves_jobs_running`（HEAD：`crates/thala-daemon/tests/lifecycle.rs:2156`）；Windows 為 `windows_s11_2_daemon_ctrl_break_leaves_jobs_running`（HEAD：`lifecycle.rs:2162`），共用 `s11_2_daemon_shutdown_leaves_jobs_running`（`lifecycle.rs:2254`）。主 repo 唯讀 grep 結果相同。判定：存在，不列真缺，規格列已改名。
- `_core_half` 測試：`c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half`（`crates/thala-daemon/tests/harvest.rs`）與 `s9_6_1_new_skill_visible_to_next_job_without_restart_core_half`（`crates/thala-daemon/tests/core_loop.rs`）皆存在；規格 §12 只列這兩個名稱，不帶後綴的 daemon 半邊不是 fixture 項目（2026-10-15 核對），無缺口。

### A.2 在待合併分支上已存在（未改名）

**WP10**（`wt/m3-core/m3-core-loop-harvest`，69c9cbc）：
- E1：`c8_a_core_kill_mid_harvest_is_atomic`（`crates/thala-daemon/tests/core_loop.rs:1185`）；`c8_no_expected_build_job_continues_after_confirmed_exit`（`core_loop.rs:1562`）；`s7_2_stage_with_unconfirmed_exit_is_not_redispatched`（`core_loop.rs:2490`）。
- E2：`c5_observed_model_mismatch_is_contract_violation`（`crates/thala-daemon/tests/c5.rs:154`）；`c5_unobservable_identity_is_not_silent_success`（`c5.rs:164`）；`c5_ignored_option_is_contract_violation`（`c5.rs:200`）；`c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step`（`crates/thala-daemon/tests/c6.rs:269`）；`c6_malformed_snapshot_is_not_persisted_and_projection_survives`（`c6.rs:171`）；`c6_one_claim_facts_error_does_not_stop_tick`（`c6.rs:105`）。
- E2，僅見於 WP10 工作樹（未提交，不在 69c9cbc）：`c6_local_gate_completes_when_all_subscriptions_unavailable`（`c6.rs:596`）；`c6_executor_config_corruption_blocks_only_dependent_claim`（`c6.rs:397`）；`c6_timeout_classified_timeout_not_unknown`（`c6.rs:514`）。
- E4：`s9_6_1_every_job_records_list_digest_and_used_skills`（`crates/thala-daemon/tests/harvest.rs`）；`s9_4_skill_mutated_during_job_is_input_mutation`（`harvest.rs:449`）；`s9_6_required_skill_omitted_is_contract_violation`（`harvest.rs:467`）；`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage`（`crates/thala-daemon/src/core_loop.rs:1260`，src 內單元測試）。
- §11.7：`s7_2_pending_ready_job_not_redispatched`（`crates/thala-daemon/tests/core_loop.rs:2243`）；`s12_reserve_not_duplicated_on_refused_launch`（`core_loop.rs:2664`）。
- S5：`c3_1306_live_recoverable_failures_never_block`（`crates/thala-daemon/tests/regression.rs:132`）；`c3_1307_long_job_does_not_block_control_plane`（`regression.rs:474`）。
- #1302：`c4_1302_worktree_exec_unloaded_or_child_process_package_is_history_only`（`crates/thala-daemon/tests/harvest_1302.rs:642`）；`c4_1302_worktree_exec_tracked_script_with_package_in_worktree_binds_build`（`harvest_1302.rs:611`）；`c4_1302_worktree_exec_installed_package_loaded_outside_worktree_is_history_only`（`harvest_1302.rs:626`）；`c4_1302_reviewer_result_measured_and_applied`（`harvest_1302.rs:499`）；`c4_1302_non_current_harvest_does_not_raise`（`harvest_1302.rs:521`）；`c4_379_harvest_payload_verdict_is_ignored`（`crates/thala-daemon/tests/harvest.rs:180`）；`c4_379_review_verdict_from_findings_not_payload_field`（`harvest.rs:376`）。

**WP12b**（`wt/m3-core/m3-worktree-cleanup`，3030618）：
- E7：`e7_builder_branch_switch_is_branch_mutation`（`crates/thala-daemon/tests/e7.rs:48`）；`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated`（`e7.rs:308`）；`e7_builder_seed_metadata_edit_is_input_mutation`（`e7.rs:313`）；`e7_readonly_job_detached_head_is_not_violation`（`e7.rs:385`）；`e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`（`e7.rs:417`；同名另見 WP10 `harvest.rs:578`）。
- S8：`s17f_6_cleanup_zero_after_real_claim_close`（`crates/thala-daemon/tests/worktree.rs:1926`）；`s17f_2_reconcile_moves_only_orphans_under_worktree_root`（`worktree.rs:1669`）；`s17f_4_remove_failure_after_deleted_is_retried_after_restart`（`worktree.rs:2394`）。

**WP13**（`wt/m3-core/m3-cli-doctor`，d8f8759；2026-10-14 已合併為 `235c88f`，以下測試於 merged tree 存在，E3 已交付，見 §1）：
- E3：`s11_12_declared_model_without_observation_is_labelled_unverified`（`crates/thala-daemon/tests/cli.rs:622`）；`s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch`（`crates/thala-daemon/tests/regression.rs:825`）。
- S5：`c3_1338_live_restart_always_has_exit`（`regression.rs:1212`）；`c3_1170_live_status_shows_exactly_admittable_actions`（`regression.rs:707`）。
- S1（非 M3 出關）：`s11_12_credential_removed_reflected_on_rediscover`（`crates/thala-daemon/tests/cli.rs:636`）。

### A.3 真缺（3 項）

1. **已合併 WP6：F-1302-20 (b)**。`c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe`（`crates/thala-daemon/tests/uid.rs:592`，測試本體至 688 行）只見 (a)（worktree 內 `fixture_pkg`）與 (c)（job UID 寫入 runtime 目錄遭拒）；(b)（只有 worktree 外的已安裝 pkg → `artifacts_verified=Some(false)`、HistoryOnly）斷言未見，`wt/m3-core/m3-wp7-followup` 的工作樹內亦未見。依核對結論已排入 WP7 後續包。**2026-10-14 更新：已解決**。(b) 斷言位於 `c4_1302_uid_worktree_exec_installed_package_outside_worktree_is_history_only`（`crates/thala-daemon/tests/uid.rs:694`，斷言於第 807 行），隨 `m3-wp7-followup` 合併（`m3-wp7-followup-merge`）。
2. **待合併 WP10 r9：F-C6-2** `c6_missing_cli_marks_doctor_other_harness_continues`。（2026-10-13 核對時無同名或同義測試。）**2026-10-14 更新**：WP10 r9 已實作於 `wt/m3-core/m3-core-loop-harvest`（`crates/thala-daemon/tests/c6.rs:269`，tip `eaafce2`），**未合併**，feature 內仍無；**2026-10-14 再更新：WP10 合併後已存在於 merged tree（`crates/thala-daemon/tests/c6.rs`），已解決**（兩平台 run 證據見 §1 E2）。
3. **待合併 WP10／WP12b 整合輪：`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` 清理半邊**。取消半邊：HEAD `crates/thala-store/tests/budget.rs:283`（`launch_racing_claim_close_is_cancelled_without_binding_released_reservation`）；收取半邊：WP10 `crates/thala-daemon/tests/harvest.rs:1197`（`wp9_gap_05_launch_racing_cancel_core_collects_closed_claim_as_history_only`，69c9cbc）；清理半邊：無對應測試。

### A.4 併入他測試（1 項）

- `s9_6_required_skill_runtime_unreported_is_contract_violation`：HEAD 已有同名獨立測試（`crates/thala-daemon/tests/harvest.rs`，2026-10-15 核對）；純函式部分另由 `crates/thala-domain/tests/m3_pure.rs` 的 `job_result_from_terminal_7_4_1_priority_table` 第 10 列覆蓋。

### A.5 結論與差異

- 原列 52 項：改名 9（A.1）＋待合併分支已存在 40（A.2）＋併入他測試 1（A.4）＋真缺 2（A.3 的 2、3）＝ 52。A.3 的 1 為 A.1 第 7 列的 (b) 斷言。
- 與唯讀核對者結論的差異：核對者判為「真缺 2 項屬已合併 WP」。本輪以 `git grep` 與主 repo 唯讀 grep 確認 Windows sigterm 測試存在（A.1 末項），故已合併 WP 的真缺只剩 A.3 的 1 項；待合併 WP 的真缺為 2 項。
- 規格其他章節仍含改名前的舊名，共 20 行：§0.4（1 行）、§1.3（1 行）、§6.1.2（1 行）、§6.6.3（2 行）、§6.7.2（1 行）、§7.4.2（3 行）、§7.5（1 行）、§9.4（2 行）、§12.2（7 行，含 F-SD1 的 `s11_2_daemon_sigterm_leaves_jobs_running`）、§15（1 行）。依本輪範圍（§12.1／§12.3）未改，待另行決定。

## 附錄 A.6：仍開放的已知缺口（2026-10-14，依 §14.6 與 pending 檔）

- **`_core_half` 測試**：兩者皆存在於 HEAD，規格未列 daemon 半邊，無缺口（2026-10-15 核對；原列為待確認）。
- **`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` 清理半邊**：無對應測試（見 A.3 第 3 項）。
- **WP10 已知限制（交 M4）**：（1）Core 停止在 Git 子行程期間不可中斷（§7.1）；停止延遲上限為單一 git 命令時長，SQLite busy（120／600 秒）為例外。（2）`git_operations.ship_candidate_id` pending 期間為 NULL，ID 由 immutable 請求欄位決定性重建（§7 第 16 項）。（3）legacy pending git 操作的寬限自首次觀察起算，固定 120 秒（§7 第 17 項）。（4）ship ref（`refs/thala/ship/<ship_candidate_id>`）回收需新 DDL 與操作型別。（5）衝突路徑端到端證明口徑：預置來源候選與 S0 evidence → 解決候選 R 經真 Core 收取與 review → Approve → S1 形成 → integration 派工；此為派工證明，非 gate 執行完成。（6）`wait_for_runtime_identity` 固定 10 秒（`crates/thala-daemon/tests/common/core_loop.rs`）。
- **`c3_1307` 無進度期限**：進行中，由 WP10 整合輪承擔（`m3-wp13-r5-rulings` (e)）。
- **review 列非 current 卻持有 worktree 的 1/5 停滯**：Core 側，待 WP10（`m3-wp12b-r8-rulings` 之後的殘留；快照顯示容量 2、非容量問題）。
- **WP12b 已知限制（2026-10-14）**：（1）ship ref 回收交 M4（見上列 WP10 第 4 項）。（2）`register_succeeded_candidate_refs` 替代路徑已移除（`m3-wp12b-r7` (h)，WP10 併入後）。（3）`s11_12_daemon_startup_inventory`（WP7／WP8）Windows 間歇，見下列 Windows 間歇項。
- **fake harness 全域 exec 計數退路**：`THALA_FAKE_EXEC_COUNT` 在多 job 共計時會誤判重跑；真流程 fixture 必須在 scenario 設定 `exec_count_dir`（`exec_count_dir` 已於 WP12b 合併；`m3-wp12b-r8`、`s17f_6` 已修）。
- **Windows 間歇（WP10 合併後仍有）**：`s11_12_daemon_startup_inventory`（WP7／WP8 測試；Windows 間歇，r14 Windows 敗；WP12b 已改 60 秒等待，根因未確認）、`s11_2`（WP7 憑證複製路徑；WP10 裁決：Windows 接受 Collected 或 AlreadyCollected）、`c6_1`（疑 8.3 短名，WP12b 併入後觀察；裁決：actions 期望兩行）。`ci_wrapper` 子行程提早 drop TempDir 的測試未定位（diag.log 記父測試名）。
- **WP13 已知限制（2026-10-14，`m3-wp13-merge`）**：`wait_with_progress` 無總上限（進度值有限）；壞 daemon-ready 只驗降級路徑。F-R3「exit 一定有」以 store `process_tree_exits` 為準，status 收取前顯示 durable Launched。
