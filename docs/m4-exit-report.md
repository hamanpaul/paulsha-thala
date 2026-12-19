# M4 出關報告（WP15 撰寫）

## 0. 判定與摘要

**狀態：M4 出關（Linux 容器實機，2026-10-21；生效前提為 `feature/m4-core` 最終 PR 之 GitHub CI 全綠，見 §9）。** 依 `feature/m4-core`、`docs/m4-spec.md`（§1.3、§1.5、§1.6、§1.7、§12.3、§13.3、§14.6、§15）、`docs/runbook/j*.md` 與編排者提供的 WP15 事實表（2026-10-21）撰寫。

### 判定總覽
- **出關條件 X1～X9**：9 項全部判定為**已交付**（見 §1）。其中 X7 依 owner 2026-10-20／10-21 裁決（`m4-wp14-vendor-rulings`）改以 Anthropic 官方 API（`claude-haiku-5-5`，每月 200 美元換算 72,000 `kilo_tokens`）交付與實證，M4 只支援 Anthropic 官方端點（計畫原文寫「pi Azure／LiteLLM fallback」，此偏差已記於 §1 與 §7）；X8 在無真實 GitHub token（O-06）下依 §1.3 備註與 §1.5 矩陣以 fake `gh`（`thala-fake-gh`）完整證明。
- **非阻擋項 W-1（Windows 真 harness，§1.7）**：**未完成，列為 M6 前置條件**（W-1 不是 M4 出關條件，不影響 X1～X9 判定）。
- **分支與合併**：`feature/m4-core` 依序合併 WP0a～WP14b（`31cd955` 為 WP14b 合併）、`m4-flaky-carryover`（`01fcb6a`）、`m4-wp14d-runbook`（`a764626`）、`m4-wp14c-real-harness`（`4480368`；另 `61945a7` 修正 wp14c 回歸測試假路徑以通過 R-21）。每次合併後本機 preflight-ci 全綠（policy、fmt、clippy、tests、windows-check、windows-target-clippy、domain-deps）。GitHub CI 依 owner 政策（2026-10-17）只在 feature 完成開 PR 時執行。

---

## 1. 出關條件 X1～X9 對照表

狀態欄僅使用 `docs/m4-spec.md` §1.3 規定的三種值：**已交付**、**實作完成、缺實證**、**未完成**。

| 出關 | 計畫原文（行號） | 狀態 | 代表 fixture（`docs/m4-spec.md` §12.3） | 證據來源與說明 |
|---|---|---|---|---|
| **X1** | C5（全部 harness）、C6（execution subset）、C8（A/B/C/D）、C9 在容器化部署下全綠（L2162） | **已交付** | **C5**：F-X1a、F-X1b、F-PI8<br>**C6 subset**：F-C6S1～F-C6S5、F-GH2、F-GH3<br>**C8-A**：F-C8A1、F-X0a、`c8_a_core_kill_reattaches_same_attempt_same_generation`<br>**C8-B**：F-C8B1、F-C8B3、F-INIT4、F-INIT5、F-X0a、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`<br>**C8-C**：F-C8C1～F-C8C5、F-X0a<br>**C8-D**：F-REL1～F-REL10、F-REL13、F-REL17～F-REL20、F-REL23、F-REL25、F-REL27～F-REL29、F-REL31～F-REL34、F-X0a<br>**C9**：F-C9-1～F-C9-21 | 1. `docker/tests/wp14.sh`（WP14a，29/29 PASS）：於 `ci-release` 實跑 F-X1a、F-C8A1、F-C8B1、F-C8C1、F-C8C2、F-DR4、F-REL1、F-C6S3、F-C6S5、F-CT6；於 `ci-test` 重跑 M3 容器測試名單。<br>2. `docker/tests/wp14b.sh`（WP14b，prod image，26/26 PASS）：F-X0a prod 重跑全數通過，且 prod 與 ci-release 出貨二進位 sha256 一致。<br>3. `docker/tests/wp14c.sh`（WP14c，prod image，r12／r13 兩次 6/6 PASS）：F-X1b 真實 codex（`gpt-6-luna` ×2，`uid_separated`）、claude（`claude-haiku-5-5` ×1）、pi（`claude-haiku-5-5` ×1）全部 `outcome=completed` 且 `observed == selected`；agy 依 O-02 `dispatch_enabled=false` 只做 X4 discover。<br>4. 證據層級：C8-D 中 F-REL1 為容器實機（`wp14.sh` 與 `wp14b.sh` PASS）；其餘 F-REL 與 F-C9 屬 CI 或 test-support 層證據（WP11、WP12 測試與 proptest），不是容器實機 PASS。容器層另有 `WP8_READY=1 WP13_READY=1 docker/tests/wp4b.sh`（C9 fixture 含 fake harness smoke Done，`m4-wp8-merge`）與 runbook J8／J9／J11 prod 實跑（見 §4）。 |
| **X2** | 殺容器並重啟後，running job 被重新發現或以確定性重試恢復，不產生重複執行，不丟失 claim state（L2164） | **已交付** | F-C8C1～F-C8C4、F-VOL1～F-VOL5、F-DR1、F-DR3、F-ISO5、F-ISO9、F-ISO11、F-ISO18 | `docker/tests/wp4a2.sh`、`docker/tests/wp8.sh`（連續三次全過）、`docker/tests/wp14.sh`、`docker/tests/wp14b.sh`（prod 重跑 F-C8C1、F-C8C2、F-VOL1、F-VOL3 PASS）。容器模式停用 `boot_id` 退路，僅依 `THALA_RUNTIME_INSTANCE_ID` 判定；確認舊 job 不存在且租約 UID 程序歸零（`processes_cleared_seq`）後才收取或發起新 attempt。 |
| **X3** | 容器內檔案權限與 UID 驗證：candidate 測試跑在獨立 UID，看不到 production `/state` 與 credential（L2166） | **已交付** | F-CT1～F-CT7、F-ISO1、F-ISO2、F-ISO4、F-ISO12～F-ISO17、F-ISO19、F-ISO20、F-REL8、F-REL17、F-REL22、F-REL24、F-REL26、F-IMG1、F-IMG7、F-IMG9、F-IMG10、F-X0a | 1. 本機 root-mode 測試 48/48 PASS（WP8 46/46，WP14c 後 48/48）。<br>2. `docker/tests/wp14b.sh`（prod 重跑 F-IMG1～F-IMG5、F-IMG8、F-IMG9、F-CT1～F-CT3、F-CT5、F-CT7、F-ISO4、F-ISO12、F-ISO14 PASS）。<br>3. `docker/tests/wp14c.sh`（r12／r13）：真實 codex job 隔離為 `uid_separated`；F-CRED7 與 `output_scan` PASS。<br>4. §1.3 要求的 `refresh_freshness(docker_api_probe)` 紀錄（`m4-x3-probe-evidence-merge`）：2026-10-22 以 prod image（`sha256:b23b9335…`）重跑 F-X0a 26/26 PASS，EVIDENCE 的 `x3_docker_api_probe` 顯示 F-INIT4 的 `refresh_freshness(docker_api_probe)` `last_started_unix`＝`last_ok_unix`＝1792596136、`last_error` 為空；全部 31 個案例 `docker_api_reachable` gate 0 列（含已關閉列）；F-X0a 判定已納入此條件（`docker/tests/wp14b.py` `check_x3_probe`）。見 §3.1「F-X0a 第二次重跑」。<br>5. F-IMG10 為 WP8 容器腳本 `docker/tests/wp8.sh` 實跑（連續三次全過，`m4-wp8-merge`）。 |
| **X4** | 四種 harness（codex、claude、agy、pi）都在容器內被正確 discover（L2168） | **已交付** | F-SNAP6、F-SNAP7、F-SNAP10、F-PI1、F-IMG4、F-IMG8、F-X4a | `docker/tests/wp14b.sh`（F-IMG4、F-IMG8、F-SNAP6 PASS）與 `docker/tests/wp14c.sh`（r12／r13 F-X4a PASS）：容器內四種 harness 皆完成 discover——agy `1.4.3` `login=unknown`（誠實回報）、claude 可用模型 `haiku`／`sonnet`、codex 與 pi 皆為 `logged_in`。 |
| **X5** | 移除某個 harness 的 credential 後，下一個週期 snapshot 正確反映該 harness 不可用，不影響其他 harness（L2170） | **已交付** | F-SNAP1～F-SNAP5、F-SNAP8～F-SNAP10、F-Q1、F-Q5～F-Q7、F-CRED7、F-CRED8、F-CTL6 | 容器實機證據：`docker/tests/wp14b.sh` F-SNAP6 PASS（prod 重跑）與 `docker/tests/wp14c.sh`（r12／r13）F-Q5、F-CRED7 PASS。F-SNAP1～F-SNAP5、F-SNAP8～F-SNAP10、F-Q1、F-Q6、F-Q7、F-CRED8、F-CTL6 等其餘 fixture 為測試存在（CI／test-support 層），本報告無容器實機 PASS 紀錄。 |
| **X6** | 更新 `/skills` 後，下一個週期 snapshot 正確反映新 skill 清單，下一個 job 不重啟即可見（L2172） | **已交付** | F-SK1～F-SK7、F-RET2、F-X6a | WP5／WP4b 測試與 `docker/tests/wp14c.sh`（r12／r13 F-X6a PASS）：以 `thala-ctl sync-skills` 同步新世代後，不重啟 daemon／容器，Core 週期掃描自動更新 `skill_list` snapshot 與 generation，下一個真實 job 的 pinned 清單與 materialized skills 即包含新探針 skill。 |
| **X7** | 訂閱型 harness 額度不足或被排除時，能按 policy fallback 到 pi（Azure／LiteLLM），且受 API budget 約束（L2174） | **已交付** | F-PI2～F-PI7、F-PI9、F-B1、F-B2、F-B5、F-B7、F-B8 | WP1／WP3／WP6／WP7 單元與整合測試全綠，且 `docker/tests/wp14c.sh`（r12／r13 F-B7 PASS）：當僅啟用 pi 時，經 Anthropic 官方端點以 `claude-haiku-5-5` 執行真實 job（API budget 72,000 `kilo_tokens`），`reserve`／`bind`／`usage`／`settle` 各一列，`usage` 來源為 `api_response`。<br>**規格偏差註記**：依 owner 10-20／10-21 裁決（`m4-wp14-vendor-rulings`），M4 改用 Anthropic 官方 API，只支援 Anthropic 官方端點，不支援計畫原文寫的 Azure／LiteLLM 端點（非官方端點列 M5）。 |
| **X8** | GitHub conditional refresh 不因重複 monitor 查詢而耗盡 API budget（L2176） | **已交付** | F-GH1～F-GH10 | WP10 測試（`thala-fake-gh`、Unix socket 整合測試；CI／test-support 層）：F-GH1 為連續 1000 次 status／inspect／events 查詢，fake gh 呼叫次數只來自 forge worker 排程、`forge_api_windows.requests` 不隨查詢增加；F-GH 系列涵蓋 ETag 304、視窗計數（spawn 前計數）、429／403 退避等規格內容。容器 `wp14.sh` 案例清單（`m4-wp14a-merge`）不含 F-GH 案例，本報告無 F-GH 的容器實機 PASS 紀錄。依 §1.3 與 §1.5（O-06 未提供真實 GitHub token），X8 以 fake `gh` 判定已交付，真實 token 實跑屬 M5。 |
| **X9** | C9 installer 能在零人工編輯檔案的前提下，完成對舊系統的檢查、停止、刪除與 Thala 啟動（L2178） | **已交付** | F-C9-1～F-C9-21 | WP12 測試（含 proptest model check）、`WP8_READY=1 WP13_READY=1 docker/tests/wp4b.sh`（C9 fixture 十七步含 fake harness smoke Done 完整通過），以及 runbook J11 實跑（失敗回復路徑 PASS；prod 無憑證下第 1～14 步 Done、第 15 步依 1800 秒單調截止停在 `SmokeFailed`）。依 O-03 裁決，M4 對象為 `FixtureLegacy`，真實 cortex cutover 屬 M6。 |

---

## 2. 資源未到位矩陣（`docs/m4-spec.md` §1.5）

| 資源 | 阻擋的出關條件 | 不阻擋的部分 | 本輪實際狀態與處置 |
|---|---|---|---|
| **pi 執行檔、endpoint、API key、API budget 上限（O-01）** | X4（第四個 harness）、X7；X1 的 C5 中 pi 那一列 | X1 的 C6／C8／C9、X2、X3、X5、X6、X8、X9；X1 的 C5 中 codex／claude 兩列；WP1～WP13 的全部 fake 測試 | **已到位（改用 Anthropic 官方 API）**。owner 10-20／10-21 裁決安裝 npm `@earendil-works/pi-coding-agent@1.3.0`（package-lock 鎖定），provider 為 Anthropic 官方端點，model 為 `claude-haiku-5-5`，憑證由 `ANTHROPIC_AUTH_TOKEN`（綁定 Default workspace）經 `thala-ctl sync-creds` 交付，API budget 為每月 200 美元換算 72,000 `kilo_tokens`。WP14c F-X4a 與 F-B7 實機通過。**偏差**：計畫 X7 寫「pi Azure／LiteLLM fallback」，M4 只支援 Anthropic 官方端點。 |
| **agy 官方安裝來源與 sha256（O-02）** | X4 中 agy 的容器內 discover（若連 host 已安裝檔也未獲同意複製） | 全部其他 X（agy `dispatch_enabled=false`，M3 已裁決） | **已到位（本機固定副本）**。owner 10-20 授權以本機固定副本 `1.4.3`（`THALA_AGY_FILE`＋`THALA_AGY_SHA256` 核對）放入本機 prod image（不推 registry），`dispatch_enabled=false`、只 discover。WP14b F-IMG2／F-IMG4 與 WP14c F-X4a（`login=unknown` 誠實回報）皆通過。 |
| **GitHub 唯讀 token（O-06）** | 無（X8 與 C6 subset 在 M4 以 fake gh 即可完整證明機制；真 token 實跑屬 M5 L2200） | 全部 X | **未提供**。依 §1.3 與本矩陣，X8 與 X1 C6 subset 以 `thala-fake-gh` 完成驗證；真實 GitHub token 實跑交接至 M5。 |
| **Cortex 真實樹（O-03）** | 無（計畫 L2234、L2250 已把真實 cutover 放在 M6） | 全部 X（M4 用 fixture legacy） | **依規格不納入 M4**。M4 release flavor 不含 legacy adapter（`--legacy fixture` 退出 2 拒絕），C9 以 `FixtureLegacy` 與 `thala-fake-legacy` 完成驗收；真實 cortex adapter 與 cutover 屬 M6。 |
| **容器實機（docker daemon＋Linux root）** | X1～X9 全部「容器」列、X3 的跨 UID 實證、UID 分離下的 E4 重做 | CI 可跑的全部 fake 版 | **已到位**。於編排者本機 WSL2 Docker 實跑 WP4a-1、WP4a-2、WP4b、WP8、WP14a（`wp14.sh` 29/29）、WP14b（`wp14b.sh` prod 26/26）、WP14c（`wp14c.sh` 6/6）與 runbook J8／J9／J11，root-mode 測試 48/48 通過。 |
| **編排者本機真實憑證** | X1 的 C5 實機、X4、X5 的實機列 | CI 可跑的全部 fake 版 | **已到位**。真實 codex、claude、pi 憑證只經 `thala-ctl sync-creds` 交付至容器，完成 WP14c（r12、r13 兩次 6/6 PASS）。10-21 r18 實跑時 codex 週額度用罄，r18 驅動的完整補跑列為出關後待補證據（見 §3.2 與 §7）。 |
| **Windows 主機與真實憑證（W-1，§1.7）** | 無（W-1 不是出關條件） | 全部 X | **未完成，列為 M6 前置條件**（本輪未在 Windows 主機執行真實 harness；Windows 交叉編譯與 clippy 持續通過）。 |

---

## 3. 容器實機證據

### 3.1 F-X0a prod 重跑（WP14b，2026-10-21，prod image，`docker/tests/wp14b.sh`）
- **測試結果**：26/26 PASS。涵蓋清單全部項目：
  - `F-INIT4`、`F-INIT5`
  - `F-IMG1`、`F-IMG2`、`F-IMG3`、`F-IMG4`、`F-IMG5`、`F-IMG8`、`F-IMG9`
  - `F-C8A1`、`F-C8B1`、`F-C8B3`、`F-C8C1`、`F-C8C2`
  - `F-VOL1`、`F-VOL3`
  - `F-REL1`
  - `F-CT1`、`F-CT2`、`F-CT3`、`F-CT5`、`F-CT7`
  - `F-ISO4`、`F-ISO12`、`F-ISO14`
  - `F-SNAP6`
- **二進位與環境核對**：比對 prod 與 `ci-release` 出貨二進位 sha256 一致；輸入 image 綁定受審 source tree。
- **Linux root-mode 測試**：WP14b 時 46/46 PASS，WP14c 補測後為 **48/48 PASS**。

#### F-X0a 第二次重跑（2026-10-22，X3 取證）
- **背景**：依 §1.3 出關判定規則，X3 需要 `refresh_freshness(docker_api_probe)` 紀錄與 `docker_api_reachable` gate 的零列證據（`m4-x3-probe-evidence-merge`）。
- **重跑結果**：以 prod image（`sha256:b23b9335…`）重跑 `docker/tests/wp14b.sh`，F-X0a 26/26 PASS。
- **`x3_docker_api_probe` 證據**：F-INIT4 的 `refresh_freshness(docker_api_probe)` `last_started_unix`＝`last_ok_unix`＝1792596136、`last_error` 為空；全部 31 個案例 `docker_api_reachable` gate 0 列（含已關閉列）。F-X0a 判定已納入此條件（`docker/tests/wp14b.py` `check_x3_probe`）。
- **揭露並修正的產品競態**：`release.rs` 的 `reap_probe` 讀 `/proc/<pid>/status` 遇 ESRCH（程序在列舉與讀取之間結束）被當錯誤，使 `release install` 偶發拒絕（F-REL1 曾因此失敗）；改為與 ENOENT 同視為已消失，其他錯誤仍 fail-closed；修正後 F-REL1 PASS。

### 3.2 WP14c 真實 harness（`docker/tests/wp14c.sh`，prod image）
- **憑證交付**：真實 codex、claude、pi 憑證只經 `thala-ctl sync-creds` 交付至 `$THALA_HOST_ROOT/creds`。
- **r12、r13 實跑結果**：兩次皆 **6/6 PASS**（`F-X4a`、`F-X1b`、`F-Q5`、`F-X6a`、`F-CRED7`、`F-B7`），且 `output_scan` PASS、`cleanup` PASS。
  - **r13 真實 job 明細**：共 4 個真實 job——codex `gpt-6-luna` ×2、claude `claude-haiku-5-5` ×1、pi `claude-haiku-5-5` ×1；全部 `outcome=completed` 且 `observed == selected`；codex job 隔離模式為 `uid_separated`。
  - **F-X4a**：四種 harness 全部完成 discover——agy `1.4.3` `login=unknown`（誠實回報）；claude 可用模型 `haiku`／`sonnet`；codex、pi 皆為 `logged_in`。
  - **F-B7**：pi 經 Anthropic 官方端點、模型 `claude-haiku-5-5`、API budget `72,000 kilo_tokens`，`dispatch_enabled` 只開 pi；`reserve`／`bind`／`usage`／`settle` 各一列，`usage` 來源為 `api_response`。
- **r14～r18 驅動強化與待補跑說明**：
  - 產品程式碼自 r13 起只改 `layout.rs` 測試模組；r14～r18 只強化驗收驅動的密鑰掃描（排除限精確授予位置、值比對含容器內刷新值累積、probe 輸出自我比對、host 端白名單讀取、discovery 暫存 HOME 授予位置與 F-SNAP9 殘留檢查）。
  - r17 以新驅動實跑 4/6 PASS（其餘 2 項因掃描誤判 discovery 暫存 HOME，已於 r18 修正）。
  - r18 實跑時因 codex 週額度已用完，codex job 失敗、後續案例連帶失敗，但 `output_scan` PASS。r18 驅動的完整實跑待 codex 額度重置後補跑（列為出關後待補證據，不影響 X 判定的產品證據）。
- **真實實跑揭露並已修正的產品缺陷**：
  1. 容器 `/claim/skill-cache` 擁有者錯誤（原為 root，Core 寫不進導致 `skill_list` snapshot 永不產生；已改為 Core UID 0755，並對既有 `root:root 0755` 真目錄設唯一單層 `chown` 升級例外）。
  2. planner 格式錯誤在收取時判為 `OutputInvalid`，依授權重試；升級前已因 plan 採納失敗受阻的 claim 請先 cancel 再重送，不會自動復原。 收取交易同時保存淨化後的 JSON pointer，不保存欄位值或不合規欄位名稱；空字串表示無法定位。doctor 只顯示 open claim 最新已收取 planner attempt 的診斷；重試 prompt 只顯示該 stage 最新已收取 attempt 的診斷，較新 attempt 沒有診斷時不回溯。
  3. codex 在容器內因 bubblewrap（`bwrap`）無法建立 user namespace 而失敗（容器部署改用 `--sandbox danger-full-access`，local 部署維持 `--sandbox workspace-write`＋`--add-dir {home}`，見 §5 第 1 項）。

---

## 4. Runbook 實跑（J8、J9、J11）

於 2026-10-21 以 prod image a／b 兩版、容器網路 `none`、不提供憑證執行四輪實跑：第一輪揭露缺陷 → WP14d（`r1`～`r9`）修正 → 第二、三輪全面重跑 → 第四輪補跑受 `r9`（入口分流 stdout／stderr）影響的步驟。完整逐輪紀錄見 `docs/runbook/j8.md`、`docs/runbook/j9.md`、`docs/runbook/j11.md`（其餘 J1～J7、J10、J12 實跑紀錄於對應 runbook 標為待補／缺實證）。

- **J8（image 升級與回退）**：
  - 成功路徑 `upgrade-image` 與 `rollback-image`（含不帶 `--accept-loss` 的 `REFUSED` 拒絕與帶旗標的成功回退）皆通過。
  - 失敗路徑 **F1**（新 image `doctor --strict` 失敗：首行 `FAILED`、退出碼 4、保留 `Drain` gate 開啟、印出備份檔名並提示 `rollback-image <old-tag> --accept-loss` 或修正後重試）、**F2a**（舊 image `doctor --strict` 失敗：停止替換容器並保留 `-rollback-previous`）、**F2b**（舊 image 起不來：自動恢復原容器為 running、Docker HEALTHCHECK `healthy`、`Drain` 仍關閉、退出碼 5 並提示人工步驟）、**F3**（保留容器存在時重跑拒絕，依提示復原後重跑成功）皆通過。
  - 「`upgrade-image` 新 image 起不來（`up` 失敗）」分支未在 prod 實跑（只由 `crates/thala-daemon/tests/wp14d_scripts.rs` 覆蓋）。
- **J9（Core hot release）**：
  - 同 schema 熱切換成功：Core pid 改變、`core-runtime.json` build 更新，而容器 instance、runtime instance、執行中 job 的 pid／attempt／generation 皆不變，放行後正常完成收取。
  - 失敗回復路徑：需要 schema 6 的 release 在 `release promote` 時同步回 `REFUSED`（退出碼 3）並提示走 J8；起不來的假 Core（schema 5）在健康期約 7 秒內自動回退至原 release（`promotion=rolled_back`，`current` 為恢復後 release、`previous` 為被撤回的失敗 release，doctor 記 `release_rolled_back`），執行中 job 不受影響。
  - 需要 migration 的 `DrainThenSwitch` 與 migration 失敗還原備份只存在於 `test-support` fixture release（prod daemon schema 範圍固定 `5..=5`），未在 prod 實跑。
- **J11（C9 取代）**：
  - 失敗回復路徑通過：release flavor installer 對 `--legacy fixture` 以退出碼 2 拒絕且零副作用；legacy 有 non-terminal claim 時於第 8 步 `Stopped(NonTerminalClaims)` 保留全部資料並維持 fence，`replace status` 與 `replace abort` 恢復正常。
  - 成功路徑（含 `12b_after_seed` 中斷與 `replace resume --recover`）：第 1～14 步全部 `Done`；第 15 步 `ProductionSmoke` 因內建 smoke claim 需要真實 harness 憑證，在無憑證環境下依單調時鐘截止（1800 秒，從 submit 前起算、含 submit 本身）停在 `Stopped(SmokeFailed)`，`IntakeClosed` 保持開啟；第 16、17 步未跑（屬無憑證環境之預期結果）。
- **`thala-ctl` 首行唯一結論**：第四輪（`r9` 修正後）30 次呼叫全部通過（stdout 恰好一行以 `OK`／`REFUSED`／`FAILED` 開頭且位於第一行，內層輸出與 stderr 皆兩格縮排）。
- **觀察項（不擋出關）**：
  - `J8-N5`／`J8-N6`：rollback 後 `release status` 的 `previous` 可能指向還原後 DB 未登記的 release；F2b 恢復原容器後 image-builtin promotion 的 `from_release` 與 `to_release` 相同（取自 `/releases/current`）。
  - `J8-N9`：upgrade doctor 失敗時，rollback／重試提示與首行 `FAILED` 結論位於同一行（已裁決接受，`m4-wp14d-merge (a)`）。
  - `J9-N4`：自動回退後 `previous` 與 `current` 相同的問題已解決。

---

## 5. 安全備註與殘餘風險（待 owner 複核）

除 `docs/m4-spec.md` §16 既列的操作規則外（例如：**不得以 M3 binary 開 M4 DB**；**容器執行中與還原期間不得以 `sqlite3` 等外部工具開 `state.db`，亦不得刪除或替換 `state.db.maint`**；**手動還原 `thala volume restore-backup` 會丟棄備份之後的 promotion 歷程，需保留時應先自行另存現役 DB**），本輪實跑確認以下三項必列安全備註與殘餘風險，待 owner 複核：

1. **容器部署的 codex 使用 `--sandbox danger-full-access`（`m4-wp14c-codex-sandbox-rulings`）**：
   - 原因：Thala 容器依 §3.6 以 `--cap-drop=ALL`、`no-new-privileges` 執行，非特權 user namespace 在容器內不可用，導致 codex 內建的 bubblewrap（`bwrap`）無法運作。
   - 現況與邊界：容器部署下 codex 改用 `--sandbox danger-full-access`（local 部署仍維持 `--sandbox workspace-write`＋`--add-dir {home}`）；隔離完全依賴外層容器、每 job 租約 UID、唯讀 `/skills`、隔離 worktree（共用 git objects 唯讀＋Core 嚴格匯入）與 `0700` job HOME。
2. **容器內刷新之無特徵 opaque token 的驅動偵測限制（`m4-wp14c-r15-rulings (c)`）**：
   - 若 harness 在容器內刷新出無固定字首特徵的 opaque token，且該值只出現在 host 端直接擷取的 `docker logs` 或 `thala` CLI 輸出，WP14c 驗收驅動對該通道只比對「host 來源值」與 `TOKEN` 樣式，無法偵測此類未知刷新值（產品本身不記錄憑證值為既有不變式；容器內檔案系統與 probe 輸出則已涵蓋容器生命週期內累積的刷新值比對）。
3. **codex job 在 job HOME 載入遠端 plugin（待 M5 或後續包處理）**：
   - 實跑觀測到 codex job 會在 job HOME 載入 `openai-curated-remote` 遠端 plugin（如 `google-drive`、`hugging-face`、`sites`、Firecrawl MCP 等），並嘗試連線第三方 MCP 伺服器；目前 job HOME 的 codex 設定未停用遠端 plugin，留待 M5 或後續工作包處理。

---

## 6. 不穩定測試處理與仍偶發清單（`m4-flaky-carryover`）

### 6.1 已修復根因（已合併於 `01fcb6a`）
- **測試與同步機制修正**（改為事件／條件等待、注入時鐘或由受測設定值推導上限，並以錯誤實作反例證明未弱化斷言）：`registered_migration`（基線必敗，根因為 skills 掃描誤含 state／release 產物）、`s17f_4`、`s17f_5`、`m3_wp7_r14`、periodic restore、crashloop、release-switch、installer、OS lock、gh timeout（`ETXTBSY`）、discovery、objects_import、C9 oracle，以及 `m3_wp13_daemon_refused_discovery_keeps_previous_snapshot`（`m4-wp5-r15-rulings`）與 `x8_slow_forge_does_not_delay_unrelated_ready_launch`（`m4-wp10-x8-timing-rulings`）。
- **產品修正**：`thala-store` 的 `connection` 與 `release` 在子程序 `fork`／`dup` 描述元仍存活時，確保正確釋放維護鎖（`<db>.maint`）。

### 6.2 仍偶發清單（高負載下偶發，各重跑 3/3 通過，未定根因）
1. `cred::tests::s11_12_discovery_copy_waits_for_a_complete_credential_generation`
2. `installer::tests::c9_adapter_refuses_path_outside_declared_root_surface_symlinks`
3. `thala-init` `linux::lifecycle_tests::s17c_1_sighup_resets_unhealthy_and_keeps_jobs`
4. `m3_wp7_os_lock_ignores_empty_and_partial_diagnostic_contents`
5. `vendor_pi_wrapper_hands_granted_key_file_to_pi_environment_only`（`ETXTBSY`）
6. `tests::s11_12_credential_removal_login_failure_still_unavailable`

---

## 7. Owner 知悉事項

1. **M3 PR #5 狀態**：`feature/m3-core` → `main` 之 PR #5 已於 2026-10-21 經 owner 指示 merge（merge commit `ea9680b`），M3 正式併入 main。
2. **W-1（Windows 真 harness，§1.7）**：本輪未執行，依規格 §1.5 與 §1.7 明列為 **M6 前置條件**。
3. **WP14c r18 驅動待補跑**：產品於 r12、r13 已取得兩次 6/6 PASS 實證；r18 強化密鑰掃描驅動後實跑時遇 codex 週額度耗盡（`output_scan` PASS），待 codex 額度重置後補跑完整 r18 驅動（列為出關後待補證據，不影響 X1～X9 判定）。
4. **X7 端點與規格偏差**：依 owner 10-20／10-21 裁決（`m4-wp14-vendor-rulings`），pi 改用 Anthropic 官方 API（`claude-haiku-5-5`，每月 200 美元換算硬上限 `72,000 kilo_tokens`，`usage_units` 計入 `input + output + cache_write + cache_read`）；M4 只支援 Anthropic 官方端點（`api.anthropic.com`），不支援計畫原文寫的 Azure／LiteLLM 端點（非官方端點移交 M5）。
5. **模型分工與額度退路**：實作模型由 JEV 依難度與額度路由；10-21 codex 週額度逼近上限後進入 luna 模式（任務拆分為單檔子任務），審查改由 agy／`gemini-4-argon`／Claude 退路執行。對抗審查自 2026-10-16 起改為 Codex `gpt-6.1-sol`（`m4-adversary-model`），已同步更新至 `CLAUDE.md`。M4 模型等級統計工具凍結於 `thala-model-eval/v1`（不在本 repo），M5 由 Thala 調度再評。
6. **§14.1 編排者暫定項與 §5 安全備註**：請 owner 複核 §5 三項安全殘餘風險及 `docs/m4-spec.md` §14.1 各暫定裁決（如 O-05 本機 CAS merge、O-10 憑證共用與不回寫、O-27 SIGTERM 不進持久 drain、O-28 API budget 總上限語意、O-30 docker API 偵測式停派工）。

---

## 8. M5 交接項目

依 `docs/m4-spec.md` §14.3、§15 與本輪實跑觀察，交接至 M5（及後續里程碑）的項目如下：

1. **M5 核心驗證與實跑（§14.3、§15）**：
   - 8 張真實 claim、同 repo 3+ claim 並行實跑、C7-A／B／C 真實 claim 實跑。
   - JEV sizing／usage／model selection／cost shadow、first-review quality、direct-subagent matched benchmark（normalized cost ≤ 1.5×）、十類故障注入量測。
   - M4 凍結於 `thala-model-eval/v1` 的模型等級統計工具，在 M5 改由 Thala 自身調度重評。
2. **GitHub 真實整合與 merge 路徑（O-05、O-06、O-21）**：
   - owner 已於 2026-10-21 裁決（M5 `m5-owner-2`）：M5 的 Thala 只在容器受管 repo 本機 merge，merge commit 由主 agent 原樣推上 GitHub；GitHub token 只給唯讀（conditional refresh 用）；不實作 `CreatePullRequest`／遠端 push。M5 需提供唯讀 token（O-06）完成 X8 真實依賴者與 provider API budget 實跑。
3. **pi 其他 provider 支援（`m4-wp14-vendor-r1-rulings (3)`）**：
   - M4 的 pi wrapper 只連 Anthropic 官方端點（未將 profile `base_url` 傳給 pi）。owner 已於 2026-10-21 裁決（M5 `m5-owner-3`）M5 試跑模型為 pi＋`gemini-4-argon`（Google Vertex）、Claude Haiku 與 GitHub Copilot `gpt-5.4`，因此 M5 需擴充 pi 的 Google provider 並新增 copilot harness（copilot 本月 owner 帳號停用非互動模式，屬試跑前置條件）。
4. **codex 遠端 plugin 停用（§5 第 3 項）**：
   - 在容器／job HOME 的 codex 設定中停用 `openai-curated-remote` 等遠端 plugin 與第三方 MCP 自動連線。
5. **Runbook 與工作包遺留觀察項**：
   - **J8-N5／J8-N6**（`m4-wp14d-merge (c)`）：`rollback-image` 後 `release status` 的 `previous` 可能指向未登記 release；F2b 恢復原容器後 image-builtin promotion 記為 `from_release = to_release`。
   - **J1～J7、J10、J12 實跑紀錄**：`docs/runbook/` 內除 J8、J9、J11 外之章節實跑紀錄待補，與 J11 第 15～17 步含真實憑證的完整 smoke 跑通。
   - **testkit 無驗收標準 stage 重推導**（`m4-wp14b-r5-rulings (3)`）：Core 對無驗收標準對應的 stage 不重推導，M5 dogfood 用正式 claim 時再評估。
   - **worktree 實體刪除失敗之 `BranchMutation` 精確判定**（`m4-wp14a-r11-rulings (d)`）：需 schema 新增實體刪除完成事實與 wrapper 觀測 seq 時再評估。
   - **candidate ref 到期掃描與 JEV 資料集引用查詢、GC 讀回實跑**（§14.3）。
6. **M6／M7 前置與長期項（§1.7、§14.3）**：
   - **W-1（Windows 主機真 harness 五項證據）**：列為 **M6 前置條件**。
   - 真實 `paulsha-cortex` C9 adapter 與 destructive cutover、paulshaclaw consumer 遷移（monitor protocol v2）屬 M6。

---

## 9. 驗證

- **各包合併後本機 preflight**：policy、fmt、clippy、tests、windows-check、windows-target-clippy、domain-deps 全綠，紀錄於 `01fcb6a`、`b2a86f8`→`a764626`、`61945a7` 與 `m4-x3-probe-evidence` 合併後 preflight。`scripts/gates.sh` 的步驟以該檔檔頭為準（fmt、clippy、test、windows、domain-deps）。本報告不聲明 WP15 工作樹的額外全綠結果。
- **合併與 CI 紀錄**：
  - `feature/m4-core` 於 WP0a～WP14b（`31cd955`）、`m4-flaky-carryover`（`01fcb6a`）、`m4-wp14d-runbook`（`a764626`）、`m4-wp14c-real-harness` 各次合併後，本機 preflight-ci 皆全綠。
  - `m4-wp14c-real-harness` 合併 commit 為 `4480368`（其後 `61945a7` 修正 R-21，preflight `PREFLIGHT_PASS 61945a7`）；最終 `feature/m4-core` PR 的 GitHub CI run 結果記錄於該 PR，GitHub CI 全綠為本報告判定生效前提。
