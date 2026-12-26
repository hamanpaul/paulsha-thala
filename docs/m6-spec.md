# paulsha-thala M6 實作規格（v0.3.10 計畫 · M6 Replacement + Handoff / Consumer Migration）— r19

> **狀態：r17（2026-12-05），定稿。r18（2026-12-16）併入 owner 12-16 裁決 Q25、Q26、Q30～Q34（交接主機 gb10、正式直接部署採非 root 同 UID、X7 範圍、A-INT 位置、a3dockerct 移 M7）。r6（12-04）已併入 owner 當日六項裁決，對抗審查六輪後通過。r7 起依 owner 12-05 的指示加入工作線 G（§8A：成果整合與回 main）；這一節經五輪對抗審查後越寫越重，r12 依 owner「有考慮過 DRY KISS YAGNI 嗎」的提醒重寫成只留必要的內容，r13～r15 是之後各輪審查的修正（經過見 §13.8）。r16 併入 owner 12-05 對 §11 十三項的裁決，定稿；r17 併入 owner 同日對三份設計先行（WP-A0、WP-B0、WP-D1）待裁決事項的裁決。r19（2026-12-24）併入 owner 12-23 裁決 Q41、Q44、Q45，補記直接提交的兩個例外（§11.2）與動態調度的現行行為（§4.5）。**
> 本版所有盤點都是唯讀查證，沒有停止、停用或刪除任何舊系統的東西。
> 標示「設計先行」的工作包，要先交出設計說明並通過審查，才進實作。
> §3～§7 的表列出的是**工作線**；派給 Thala 之前，每一項都要拆成單一契約的 claim（§10.1）。

## 0. 併入與修正總表

### 0.1 計畫章節 → 本規格落點

| 計畫章節 | 內容 | 本規格 |
|---|---|---|
| C9、§19、§19.1～§19.4 | 汰換防護與破壞性 cutover 的順序 | §6 |
| §15、§15.6 | monitor 查詢與訂閱、paulshaclaw consumer 遷移 | §5 |
| §17E | 交接契約、handoff marker、交接後第一張 claim | §7 |
| §18 M6 | 範圍與出關條件 | §1 |
| §17、§17.2、§11.8、§13 | 訂閱與 fallback、可用性判定表、失敗分類、能力分級 | §4（動態調度的約束） |
| §17C、§17D、§17F.7 | 部署、升級、自我開發安全邊界、candidate 保存 | §3、§6.4 |
| §7.6、§17E.1、§22.1 | merge queue 與 target tip；交接前主 agent 的直接實作要接受獨立審查；成果送上 forge 的機制（未決事項） | §8A |

### 0.2 owner 裁決 → 本規格落點

| 日期 | 裁決 | 本規格 |
|---|---|---|
| 2026-12-04 | C9 汰換範圍含全部 cortex 殘留，**包含 hippo instance**；hippo repo 在多 repo 完成前改由直接開 session 實作 | §6 |
| 2026-12-04 | 交接時**重建乾淨的正式 DB** | §6、§7 |
| 2026-12-04 | **docker 與直接部署都要支援，預設直接部署**；本機正式環境先改成直接部署，交接在其上一次完成。4T 碟已換上 | §3、§6 |
| 2026-12-04 | **動態調度（#29）列為 M6 出關條件** | §4 |
| 2026-12-04 | paulshaclaw：讀取改接 thala monitor；寫入在 M6 先停用；由主 agent 的 session 直接修改 paulshaclaw repo | §5 |
| 2026-12-04 | 計畫文字三處不符照建議處置（見 0.3 的 1～3） | §0.3 |
| 2026-12-04 | 額度可見性併入動態調度 | §4 |
| 2026-12-05 | 把「GitHub CI 觸發過於頻繁、成果是否比照 M5 在出關時才開 PR 合併」這個題目加入本規格，並重新對抗審查 | §8A |
| 2026-12-05 | 設計先行的待裁決事項：直接部署接受共用主機 PID 與網路 namespace、journald 保存外層日誌，#32 採合作式上限；動態調度的 planner 最低 tier3、builder 最低 tier1、reviewer 嚴格高於 builder，額度觀測重疊採保守扣除，重試上限每個 stage 各自計算；汰換 cortex **不建 fence（cortex 棄用）**、`hippo-adoption-bro-watch` 保留並改接 Thala、只服務 cortex 的維運入口依「Thala 有對應入口就改名改接，沒有就移除，Thala 修不到的到 hippo 開 issue」處理、未決的 legacy 工作有交付的補結案其餘拒絕 | §6、§0.3 第 12 項，各設計定稿 |
| 2026-12-05 | §11 十三項全部裁決。其中三項與作者的建議不同：直接部署允許退為同 UID（第 3 項）、舊環境的保存物讀回驗證通過即移除（第 7 項）、agent job 的執行緒上限為 8（第 8 項） | §11 |
| 2026-12-16 | 交接在 gb10、9900X 不在範圍（Q25）；paulshaclaw 照規格遷移（Q26）；正式直接部署採非 root 同 UID，consumer 可讀 DB 為接受的差異（Q30）；Docker API ack 由 owner 接受並由 doctor 標示（Q31）；UID 隔離完整重驗移 M7（Q32）；A-INT 在 gb10 主機的獨立 instance 彩排（Q33）；a3dockerct 移 M7（Q34） | §1.2、§2、§3、§5.1、§6、§9.3、§11 |
| 2026-12-23 | 受管的同 UID 直接部署採信 ship_required gate 的證據（Q53），修訂 M3 的裁決 3 | §11.2 |
| 2026-11-05 | 動態調度是 M6 第一項（m5-owner-70） | §4 |

### 0.3 計畫與現況的衝突（記錄，不翻案）

| # | 計畫或前一階段的文字 | 現況或裁決 | 處置 |
|---|---|---|---|
| 1 | monitor 查詢與訂閱 **v1** | 協定已是 2（M4 O-25）；M6 的 #63 第一部分把它提高為 3（12-05 已合併到受管分支） | 以現行協定為準；consumer 宣告支援範圍 |
| 2 | Linux socket／**Windows pipe** 的 consumer | paulshaclaw 與正式 Thala 都在 Linux | M6 不驗 Windows consumer，留給 M7 |
| 3 | consumer 以 cursor 斷線補漏（訂閱） | host 端採輪詢；通知是可清理的提示，不是 authority（計畫 §15.2） | 驗收改為 §5.3 的狀態恢復契約 |
| 4 | §19.3 安裝物為**單一 production container** | owner 裁決兩種部署都支援、預設直接部署 | 以 owner 裁決為準；容器部署保留（§3） |
| 5 | 選模深化、JEV auto-adopt 屬交接後（§17B.1、M7） | owner 裁決動態調度列 M6 出關 | 動態調度進 M6；JEV auto-adopt 仍在 M7 |
| 6 | §17.2：**付費探測一律禁止** | #29 列有「登入失效探測」 | 不做付費探測（§4.2 的 D6） |
| 7 | §19「不封存」 | 現有 Thala 環境含 M5 與 dogfood 的資料 | 「不封存」指 cortex 的狀態。Thala 自己的舊環境依 §6.4 保存，不匯入新 DB |
| 8 | §17E.2：marker 的條件是 MVP qualification、replacement install、production smoke | owner 另把動態調度列為 M6 出關 | marker 的條件見 §7.2；動態調度是出關條件，不是 marker 的前置（§11 第 1 項，待 owner 確認） |
| 9 | §18 M6：同 repo 兩張 ready claim 做 merge queue smoke | 安裝期間只接受一張 smoke claim，其餘送件會被拒絕 | merge queue smoke 排在開放送件之後、宣告出關之前（§7.1） |
| 10 | M4 出關報告：W-1（Windows 主機以真實 codex、claude 各跑一個 job 的五項證據）列為 **M6 前置** | 尚未完成；M6 的正式環境只有 Linux | owner 12-05 裁決：併入 M7 的 Windows 端到端驗證，M6 不做（§11 第 2 項） |
| 11 | R10、R11 以 **PR** 作為主 agent 確認與合併的單位；§22.1 把 forge 的 target-tip 保護或 local merge push 列為未決 | 現行產品的單位是受管 repo 內的 ship candidate 與最終核准，不建立 GitHub PR，受管 repo 也不推送 | M6 維持現狀：成果由主 agent 匯出，回 GitHub 的節奏依 §8A；送上 forge 的產品化不在 M6（§9.5） |
| 12 | 計畫 §19 C9（行 1658）：破壞性刪除前要有 **fence**＋第二次掃描＋writer-dead 確認 | 真實 cortex 沒有 replacement fence；owner 12-05 裁決「不修補，cortex棄用。」 | 不建 fence。刪除前的防護改為：停止並停用 cortex 的全部入口（含 2.1 的復活途徑）、第二次 scan 四項為零、確認 writer 無法復活（§6.1、§6.2）。停用與第二次 scan 之間若有入口未被停用而產生新工作，第二次 scan 會擋下；這是 owner 接受的取捨 |

## 1. 範圍、出關條件、明確不做

### 1.1 範圍

計畫 §18 M6 的項目（逐條保留）加上 owner 裁決新增的兩條工作線：

1. C9 replacement：停止並停用 cortex 的全部入口（不建 fence，§0.3 第 12 項）、第二次 authority scan、確認 writer 無法復活、刪除 legacy。
2. 安裝正式 Thala、乾淨的 SQLite、doctor、smoke claim、handoff marker。
3. paulshaclaw 改接 thala monitor，移除對 cortex 的依賴。
4. 同 repo 兩張 ready claim 的 merge queue smoke。
5. **（owner 新增）直接部署成為預設部署，正式環境採非 root 同 UID 模式；UID 隔離為可選模式；容器部署並存。**
6. **（owner 新增）動態調度（#29）。**

### 1.2 出關條件

每一條的證據都要登記成檔案或測試結果；沒有登記的不算。

| # | 條件 | 來源 | 證據 |
|---|---|---|---|
| X1 | C9 的十七步在真實 cortex 上依序完成 | §18 M6、C9、§19.1 | installer 的 journal：每一步的時間、結果、owner 對固定清單與開始時間的兩筆簽核 |
| X2 | 存在任何未結案的 claim、job、git 操作或 writer 時，零破壞性刪除並停止 | §18 M6、§19.4 | 真實 adapter 以 cortex 的真實目錄結構 fixture 重跑 C9-R1、C9-R2 與既有 C9 測試 |
| X3 | legacy 清理完成，復活途徑為零 | §18 M6 | 允許清單逐項不存在；各 repo 的 worktree metadata 與登記的 ref 已移除（§6.3）；WP-D1 列出的每一個其他使用者都已遷移，或其使用入口經 owner 核准退役且已移除，兩種情況都要有「不再依賴待刪項目」的證據；重新登入與重開機後沒有 cortex 程序（12-23 Q45：不重開機，改以自啟動檢查為證據，見 §11.2） |
| X4 | paulshaclaw 不依賴 cortex | §15.6 | §5.2 列出的每一個啟動入口，在沒有 cortex 套件的環境都能啟動並通過測試；每一個寫入入口都回停用訊息且沒有產生任何請求 |
| X5 | consumer 的狀態恢復契約成立 | §18 M6（依 0.3 第 3 項） | §5.3 的四個情境各有測試 |
| X6 | 兩種部署都能從零安裝到通過 smoke；直接部署採非 root 同 UID、user 層 systemd | owner 12-04、12-16 Q33 | 同一 image digest 的兩次彩排：直接部署從 image 匯出 runtime，在 gb10 主機以 owner 帳號及獨立 instance（`rehearsal-<run>`）依序完成匯出、產生設定、安裝 user unit、啟動（intake 關閉）、seed-repo、doctor、真實 smoke 結案；容器部署在拋棄式 thala-* 容器組以 `up --fresh` 走到 smoke |
| X7 | 直接部署（非 root 同 UID）的存活不低於容器模式；隔離上的差異是 owner 接受的差異（A-R2；owner 12-05、12-16 Q30～Q32），A-R4 必要三項各有處置 | owner 12-04、12-05、12-16、§17C、§17D | §3.4 (a)：C8 四種情境各通過一次：Core 重啟；daemon 重啟且 init 保留 instance；整體重啟以 `systemctl --user restart` 更換 instance 並清空 run 目錄；升級切換 runtime。doctor 標示部署種類、同 UID 模式與 owner 已接受的差異，同 UID 豁免標為 owner 已接受而非通過。A-R4 的處置與證據：job 非 root、daemon 拒絕 root 同 UID 且 unit 設 NoNewPrivileges；provider 停用且憑證來源與快取無 jev/key；既有測試證明證據缺漏、identity 不符或 schema 不相容時阻擋。Docker API ack 標為 owner 已接受，`doctor --strict` 通過。UID 隔離保留可選，integrate 第 14 步 root 測試及 CI root-mode 持續通過，完整清單移 M7 |
| X8 | gb10 正式環境是直接部署（非 root 同 UID）、全新 DB；主 agent 可查詢並做最終核准；consumer 只經唯讀 consumer 入口查詢，寫入一律被拒（協定層唯讀）；同 UID 下 consumer 在 OS 層可讀 DB 是 owner 接受的差異（12-16 Q30 Q-D） | §18 M6、owner 12-04、12-16 | 交接日 journal 記錄部署身分與 mode＝same-uid；monconsumer 系列測試拒絕所有寫入；paulshaclaw 只指向 consumer 入口且寫入入口已停用；doctor 列出 consumer 與 Core 同 UID 的差異 |
| X9 | 正式環境完成同 repo 兩張 ready claim 的 merge queue smoke | §18 M6 | 兩張 claim 的合併順序與 queue 事件紀錄 |
| X10 | 動態調度 D1～D10 的驗收全過，且端到端接線驗收通過 | owner 12-04、#29 | §4.3、§4.4；逐句對照見 `docs/m6-scheduling-acceptance.md` |
| X11 | handoff marker 已寫入 | §17E.2 | marker 可查詢；寫入條件的測試（§7.2） |
| X12 | 出關前必修的缺陷已修 | — | §8 各項的驗收：交接前的部分，以及安裝後驗證的紀錄 |
| X13 | 既有回歸維持通過 | 計畫通則 | 分交接與出關兩個時點，證據的組成見 §8A.4。失敗項逐一有分類與處置；原因不明的不算已處置（12-23 Q41、Q44：以本機驗證為準，不含 GitHub CI 與 Windows 原生測試，見 §8A.4、§11.2） |

### 1.3 明確不做

- 多 repo 並行與多 repo merge queue（M7，#66）。serialwrap 試點因此不在 M6 進行，移到 M7（§11 第 9 項）。
- 遠端主機（M8）。
- Windows 的 consumer、Windows 直接部署的端到端驗證（M7）。
- JEV 各判斷點的 auto-adopt（M7）。
- 從 paulshaclaw 送件到 thala（另開項目設計；M6 只停用舊的寫入入口）。
- 語意失敗重試用盡後自動換模型（#60；計畫 §11.8 不允許，見 §4.3 的 D5）。
- 跨 repo 與非 git 交付、HIL 相關項目（#48～#55、#57～#59）。

- UID 隔離直接部署的完整重驗，以及 Container 部署的 Docker 探測失敗停派（M7；owner 12-16 Q32、Q34）。

### 1.4 關鍵路徑

```
A 直接部署 ──────────────────────────┐
C monitor 補齊 → paulshaclaw 遷移 ───┤
D adapter、installer 接線 → 彩排 ────┼→ 交接日（§6.2 的十七步）→ merge queue smoke ─┐
F 必修缺陷 ──────────────────────────┘                                              ├→ 出關
B 動態調度 ───────────────────────────────────────────────────────────────────────┘
```

硬性順序：

1. C 的 thala 端先於 paulshaclaw 的改接。
2. paulshaclaw 的所有啟動入口都不再 import 或啟動 cortex，才能進入交接日。
3. 進行中的 dogfood claim 全部結案、併入 M6 整合分支並通過本機驗證（§8A 的 G-R3），才能進入交接日。
4. 交接日只有一個流程、一份 journal、一把鎖（§6.2）。
5. 動態調度可以在交接日之前或之後完成；它擋的是出關，不是交接（§11 第 1 項）。

### 1.5 操作與簽核規則

- 依 owner 12-17 Q37、Q38，交接（舊系統 cortex 的停止、停用、刪除）只需 owner 簽核兩個點：最終固定清單（停用與刪除的每一項，含 Q27 的 retire-delivered 與掃描綁定）及交接日開始時間。之後由主 agent 與 installer 依固定清單、journal 與中止條件自動執行；掃描不為零、清單或部署身分漂移、journal 不符或發生隔離事故時停下等 owner。WP-D5 唯讀演練不需簽核。正式環境的建 image、drain／reopen、改 gate 定義（經 claim 合併）與一般維運寫入由主 agent 自決並事後回報；正式容器換版只請 owner 確認一次時間，換版前先通知 Serialwrap。隔離事故由 owner 裁決，合併到 main 只在 owner 明確指示時做。規格階段唯讀盤點時訂定的原簽核規則由本條取代。
- thala repo 內的工作由 Thala 以 claim 執行，主 agent 審閱與核准。paulshaclaw 與交接日的操作由主 agent 執行。
- 成果的整合、驗證、推送與開 PR 的規則見 §8A。文件與程式一起提交到整合分支。

## 2. 現況盤點（2026-12-04，唯讀）

2.1、2.2 為 2026-12-16 gb10 盤點；其餘仍為 12-04 查證。

### 2.1 舊系統 cortex（2026-12-16 gb10 盤點）

M6 交接在 gb10，停用並清除 cortex，直接部署的 Thala 成為正式環境（owner 12-16 Q25）。9900X 留給 serialwrap，不在 M6 範圍；原 12-04 盤點是在另一台主機做的。

**服務與程序**

| 項目 | 狀態 |
|---|---|
| user 層 `cortex-monitor.service` | enabled、active；開機後 9 秒啟動，`Restart=on-failure`、`RestartSec=10` |
| user 層 `cortex-manager.timer` | enabled、active；`OnBootSec=2min`、`OnUnitActiveSec=300`；帶起 disabled 但持續執行的 `cortex-manager.service` |
| user manager | `Linger=yes`，開機即啟動，enabled 的 cortex 單元開機後會啟動 |
| 執行版本 | 兩個服務執行 `~/projects/paulshaclaw/.venv` 的 cortex 0.1.10，工作目錄為 paulshaclaw repo，環境檔為 `~/.agents/core/runtime/cortex.env` 與 `cortex-manager.env`；pipx 的 0.1.9 沒有服務使用 |
| 其他 | system 層 cortex 單元、job 範本、egress proxy、`/opt/cortex`、`/var/lib/cortex*`、`cortex-*` 系統帳號及 hippo、conventions、demo、idk instance 均不存在 |

`hippo-adoption-bro-watch` 在 gb10 不存在；owner 12-05「保留並改接 Thala」的對象在另一台主機，gb10 交接不適用。

**寫入狀態與工作**

cortex 持續寫入投影：`~/.agents/control/cortex/status.json` 約每 1～2 分鐘、`~/.agents/monitor/work-items.snapshot.json` 約每分鐘，另有 `github-issue-sync.json` 與 paulshaclaw repo 內未追蹤也未 ignore 的 `runtime/handoff/*.json` 九個檔。authority 的 `~/.agents/coordinator/jobs.json` 最後寫入 10-29，`delivery-journal.json` 最後寫入 08-29，本次開機後均未變動；`control/cortex/requests` 為零。jobs 有 144 筆（exited 109、failed 35）、slices 為零、workflows 有五筆（superseded 3、done 1、ongoing 1）。ongoing 的 `cockpit-jobs-three-axis` 自 10-28 停在 verify、needs human，依 owner 12-16 Q27 結案放棄；paulshaclaw#322 與 PR #329 不動。

**已知的復活途徑**（完整清單由 WP-D1 確認）

1. R1：`cortex-monitor.service` enabled，失敗自動重啟，加上 linger 可於開機復活。
2. R2：`cortex-manager.timer` 會在五分鐘內重新帶起 manager；必須先停 timer，不能只停 service。
3. R3：`paulshaclaw/launcher/supervisor.py` 的 `ensure_cortex`（230～283 行）在每次 psc 啟動時檢查 monitor、manager 的鎖，缺少時由 venv 啟動；`PSC_MANAGER_DISABLED=1` 可跳過。psc 正在執行，重開會重新拉起 cortex。
4. R4：`scripts/start.sh` 的 `ensure_cortex_services` 會重建 user 單元並背景啟動。
5. R5：`scripts/cutover-to-planes.sh` 會以 pipx 安裝 cortex 並 enable 單元。
6. R6：`~/.local/bin/cortex` 指向 pipx 0.1.9，paulshaclaw `.venv/bin/cortex` 為 0.1.10，psc 亦可轉送 cortex CLI。
7. R7：cockpit 的 manager tick 寫入入口隨 cockpit 執行而有效；`core/daemon.py` 的 dispatch 與 `/manager tick` 未執行。

crontab、shell rc、登入自動啟動與 agent CLI hooks 均沒有 cortex。

**狀態與安裝物（刪除範圍的候選清單）**

| 位置 | 內容 |
|---|---|
| user 層三個 cortex 單元檔及 `default.target.wants`、`timers.target.wants` 兩個連結 | 服務與 timer 定義 |
| `~/.agents/control/cortex/`、`~/.agents/coordinator/`、`~/.agents/monitor/`、`~/.agents/run/cortex/`、`~/.agents/specs/` | 狀態與執行資料；coordinator 含 paulshaclaw 審查沙箱，specs 為空 |
| `~/.agents/config/paulsha/` | `project-cortex.yaml` 與 `model-identities.yaml`，歸屬待確認 |
| `~/.agents/core/runtime/` | `cortex.env`、`cortex-manager.env`；金鑰依賴待確認 |
| pipx `paulsha-cortex` 0.1.9、`~/.local/bin/cortex` | pipx 安裝物與 console |
| paulshaclaw `.venv` 的 `site-packages/paulsha_cortex*`、`.venv/bin/cortex` | cortex 0.1.10；不可刪整個 venv，`~/.local/bin/psc` 屬 paulshaclaw，不刪 |
| `~/projects/paulsha-cortex-backup-20261021`、`~/projects/cortex-runtime/` | 0.1.10 安裝來源及 `cortex.env` 引用的 agy |
| `~/projects/paulshaclaw-worktrees/`、paulshaclaw `runtime/handoff/` | 新候選：63 個 `wf-*` 獨立 clone（1.7G，並非 worktree 登記）與 runtime 投影 |
| `refs/cortex/mirror` refs、worktree 登記與分支 | 新候選：paulshaclaw 有兩個 mirror ref、`~/prj_pri/health-integrator` 有一個；paulshaclaw 除主 checkout 外有五個 worktree 登記（三個 prunable）及七個非 main 本地分支，建立者證據待對照 jobs.json |

新候選的清理規則待 D 線定案，git 清理仍依 §6.3 證明建立者。原清單的 `~/.agents/instances/`、`coordinator-cortex/`、`runtime-pins/`、`/var/lib/cortex*`、`/opt/cortex`、system 層單元與 drop-in 在 gb10 均不存在。保留 `~/.agents/state/`（全是 paulshaclaw）、共用的 `log/`、`backups/`、`skills/` 與 `AGENTS.md`。

**cortex 的其他使用者**（完整清單由 WP-D1 確認）

| 使用者 | 依賴 |
|---|---|
| paulshaclaw | 正在執行，見 §2.2 |
| Thala 判斷金鑰 | `~/thala-host/creds/jev/key`，產生來源未查；未讀取 `cortex-manager.env` 內容，不知是否含該金鑰。列入允許清單前須證明 Thala 的 `sync-creds` 不依賴 cortex 環境檔（§6.1） |
| Thala `scripts/jev-complexity.py` | D1-11 已改為只讀 `TYPESAFE_API_KEY`，不讀 cortex env |
| hippo repo | 一個禁止依賴 cortex 的測試，保留；patchmud 沒有命中 |
| 原表其他使用者 | 憑證來源建置腳本、八支 eval router、hippo-adoption-bro-watch、canary、batch 與舊維運腳本在 gb10 均不存在 |

候選清單上的位置，在確認「沒有其他使用者，或使用者已遷移」之前，不得列入允許清單。

**與原盤點（12-04，另一台主機）的差異**

| 項目 | 原盤點 | gb10 |
|---|---|---|
| 執行中的 instance | hippo | cortex 本身 |
| 執行程式 | pipx 0.1.14 | paulshaclaw venv 0.1.10 |
| system 層 | 11 個單元、`/opt/cortex`、六個 `/var/lib/cortex*` | 均不存在 |
| `~/.agents` | 有 instances、coordinator-cortex、runtime-pins | 均不存在 |
| 環境檔 | 21 個 | 兩個 |
| 原始碼 | 主 checkout 與五個 worktree checkout | 一份 backup |
| 受管 workspace | 多個 | 只有 paulshaclaw |
| 其他使用者 | 原表列出多個 | 原表其他使用者不存在，paulshaclaw 正在執行 |
| 新候選 | 未列 | 63 個獨立 clone、handoff、三個 mirror ref，以及待查建立者的登記與分支，見上表 |

### 2.2 paulshaclaw 對 cortex 的依賴

**程式**

| 位置 | 用途 | 性質 |
|---|---|---|
| `paulshaclaw/cockpit/app.py` | JOBS 面板讀 cortex 的 status | 讀取 |
| `paulshaclaw/cockpit/app.py` 的 `action_manager_tick` | `manager_client.submit_request("tick", …, "cockpit")` | **寫入** |
| `paulshaclaw/bot/listener.py` | 建立 `ControlPlaneCoordinator` | 讀取與控制 |
| `paulshaclaw/core/daemon.py` 的 `dispatch` | `coordinator.create_job(phase, scope, payload)` | **寫入** |
| `paulshaclaw/core/daemon.py` 的 `/manager tick` | `manager_client.submit_request("tick", …, "telegram")` | **寫入** |
| `paulshaclaw/launcher/supervisor.py` | fallback 啟動 cortex monitor 與 manager daemon | 程序管理 |
| `paulshaclaw/cli.py` | `psc` 轉送到 cortex CLI | CLI |
| `pyproject.toml` | 以 git commit pin 住 `paulsha-cortex` | 套件依賴 |

`cockpit`、`bot`、`core` 都在模組頂層 import，cortex 套件一移除就無法載入。

**腳本**

| 位置 | 用途 |
|---|---|
| `scripts/start.sh` | `ensure_cortex_services`：安裝 cortex 服務、啟動 monitor 與 manager |
| `scripts/cutover-to-planes.sh` | 以 pipx 安裝 cortex、安裝並啟用服務單元 |
| `scripts/release-artifacts.sh` | 發行檢查中 import `paulsha_cortex` |

gb10 實況（12-16）：psc launcher、cockpit、cost 自 12-14 起在 tmux 執行；launcher fallback 位於 `paulshaclaw/launcher/supervisor.py` 的 `ensure_cortex`，可用 `PSC_MANAGER_DISABLED=1` 跳過；cockpit 的 manager tick 入口有效，telegram bot 與 core daemon 未執行。依 owner Q26 照規格遷移，§5.2 WP-C6～C10 在交接日前部署到 gb10 的 paulshaclaw；交接日先停 psc 或設 `PSC_MANAGER_DISABLED=1`，再停用 cortex。

### 2.3 Thala 的部署

| 項目 | 現況 |
|---|---|
| 部署種類 | 設定有 `DeploymentKind`：`Local`（預設值，M3 的行為）與 `Container`。產品程式中依部署種類分支的地方約 120 處，分佈在 16 個檔案 |
| 隔離模式 | `Local`：daemon 以 root 執行、設定了 core 與各 persona 的 UID、共用 repo 的布局檢查通過時為 UID 隔離；否則依設定退為同 UID 或只觀察。`Container`：只有 UID 隔離或拒絕啟動。受管 Local 以非 root 執行、以產生器的 `--same-uid-root`、`--same-uid-run`、`--managed-release` 旗標產生設定時為同 UID，可以啟動並種入 builtin；root 不得以同 UID 執行。M6 正式直接部署採此模式（owner 12-16），consumer 唯讀靠協定層 |
| 容器的安全條件 | M4 規格 §3.6：唯讀根目錄、禁止提權、能力集合限縮、PID 與網路邊界、資源限制、掛載清單 |
| UID 的回收 | 依 UID 掃描整個可見的 `/proc` 並終止該 UID 的行程，清理該 UID 在全域暫存位置的檔案（`uid_lease.rs`） |
| 寫死的路徑 | `/opt/thala/bin/thala-core`、`/opt/thala/bin/thala-daemon`、`/opt/thala/bin/thala-isolation-probe`、`/opt/thala/builtin-release`、`/opt/thala/cargo-vendor`、`/opt/thala/daemon.default.json`、`/opt/rust/rustup`、`/etc/thala/daemon.json`、`/run/thala` 之下數處 |
| 行程監管 | 容器的進入點是 `tini -s -- thala-init`：`tini` 是 PID 1，負責收取孤兒行程；`thala-init` 負責啟動 daemon、重啟退避與停止 |
| 操作入口 | `scripts/container/thala-ctl`，所有子命令都以 docker 為前提 |
| 正式環境 | gb10 容器 `thala-runtime`（12-16 盤點時 image 為 `thala-m6:ab56a5cb`），使用 `thala-state`、`thala-git`、`thala-claim`、`thala-releases` 四個 volume |
| 主機上的 root-mode 測試 | #85 的探針修正後，CI 的主機 root-mode 步驟仍有 12 個失敗。根因已查明：那 12 個是容器契約測試（把部署設為 `Container`），wrapper 在容器部署下要求 image 內的 `/opt/thala/cargo-vendor`，主機上沒有。這批測試本來就由 CI 的 container 工作在 image 內執行並通過 |

### 2.4 Thala 的選模與額度

| 項目 | 現況 |
|---|---|
| 選模 | 依序：依授權與可用性篩出合格候選 → builder 階段確認有可用且獨立的更高 tier reviewer → 詢問判斷（`AgentModelSelection`），有可採納的判斷就採用，否則取合格候選的第一個。目前判斷都不被採納，所以實際結果是「授權順序中第一個合格的」 |
| 可用性判定 | 已實作 §17.2 的表：週剩餘低於 10% 跳下一個、5 小時視窗耗盡暫停、限流等待、未知視為可用 |
| 額度來源 | 只從 job 輸出解析 claude 與 codex；agy、copilot、pi 一律未知 |
| 額度觀察的有效期 | 有效期上限可設定（預設 6 小時）。低於 10% 的觀察保留到重置時間，沒有重置時間時才用有效期上限；其他觀察取重置時間與有效期上限的較早者 |
| 並行 | 實際上限是設定值與所有進行中 claim 授權值的最小值。某訂閱滿格時只等待，不改派其他訂閱 |
| 預留 | 派工前在同一個交易內檢查 attempt 的綁定、並行、訂閱額度與 API 預算並寫入預留 |
| 失敗分類 | 依各 harness 表的字串比對；比對不到是 unknown。unknown 與語意類失敗沿用同一模型重試；額度與模型不可用類改派；限流與容量類等待；認證類受阻 |
| 規模 | planner 標記規模過大只會觸發 plan review，不拆分（#82） |
| 選模紀錄 | 有候選與選中者；跳過的原因不完整 |
| 策略、守門線、輪替、快報 | 都在產品外，由編排者手動或以 host 腳本處理 |

### 2.5 Thala 的 monitor、installer 與其他缺口

| 項目 | 狀態 |
|---|---|
| monitor 查詢與事件 | 已具備：status、inspect、next_step、decision_queue、workflow_progress、events(after)、subscribe、runtime_status |
| monitor 的事件 | cursor 是整數序號；通知是提示、可被清理；cursor 太舊時回 `CursorExpired` |
| monitor socket | 擁有者是 Core、權限 0600，父目錄不得寬於 0700；一般使用者連不到 |
| claim 的身分欄位、結案資訊、job 結束時間 | 缺（#62） |
| 受阻原因、等待原因、plan 採納失敗的結構化欄位 | 缺（#63） |
| 結案後 status 投影不更新 | 缺陷（#33） |
| 主 agent 無法核准 gate 變更 | 缺陷（#31） |
| installer | 有十七步流程與 `LegacyAdapterPort`。**release 版不含 legacy adapter，也不含 installer 的執行引擎**；現有流程的安裝目標是容器 |
| 安裝期間的送件 | DB 已有 claim 時只接受同一張 smoke claim 的冪等重送，其餘回 `IntakeClosed` |
| handoff marker | 沒有定義 |
| git 自動 gc | Thala 自己執行的 git 已帶 `gc.auto=0`、`maintenance.auto=false`（v0.0.1 已含）。job 在 worktree 自行執行的 git、既有物件的權限、正式環境的驗證尚未確認 |

## 3. 工作線 A：直接部署（預設）與容器部署並存

### 3.1 需求

| # | 需求 |
|---|---|
| A-R1 | 同一份 release 產物可以安裝成直接部署或容器部署；兩者都能從零安裝到通過 smoke claim |
| A-R2 | 正式直接部署採非 root 同 UID（owner 12-16）；daemon、Core、agent job 與 consumer 均以 owner 帳號執行。UID 隔離為可選模式，完整重驗在 M7；doctor 標示目前的隔離模式。同 UID 模式下，A-R4、A-R9、A-R10、A-R12 的隔離要求不適用，屬於 owner 接受的差異 |
| A-R3 | 只適用於 UID 隔離模式。**UID 專屬**：直接部署使用主機上專屬的 UID 範圍，不與任何既有帳號、其他部署或保留中的容器重疊。安裝與每次啟動都檢查；範圍內有不屬於本部署的帳號、行程或檔案時，不使用這個範圍，依 A-R2 退為同 UID。回收只作用在本部署租出的 UID |
| A-R4 | **安全條件逐項對照**：容器模式的每一項安全條件（2.3）在直接部署都要有等效措施，或由 owner 明確接受的差異。job 不能接觸主機 Docker API、判斷金鑰保護、證據缺漏或不一致時阻擋三項不得以不適用略過。同 UID 下：job 不以 root 執行（daemon 拒絕 root 同 UID），user unit 設 `NoNewPrivileges` 擋 setuid 提權；判斷服務 provider 停用，憑證來源與快取不得含 jev/key，不將判斷金鑰交給 job；證據缺漏、identity 不符或 schema 不相容時阻擋。owner 12-16 Q31 明確接受 job 可經 Docker API 取得主機 root 等效權限，設定 `docker_api_reachable_ack=true`，doctor 標為 owner 已接受；專屬帳號加固留 M7。系統層 harness 政策檔改用逐 job 使用者層設定，亦為接受的差異 |
| A-R5 | 特權模型寫明且最小：daemon 需要的能力逐項列出；不使用萬用的免密碼 sudo。同 UID 直接部署不需要任何 root 能力或 sudo；安裝、升級、退回都以執行帳號完成 |
| A-R6 | 2.3 列出的寫死路徑改為由部署設定推導。容器部署的預設值不變 |
| A-R7 | 行程監管：提供與容器相同的啟動、重啟退避、停止語意，並負責收取孤兒行程；同 UID 以 user 層 systemd（linger）加 tini -s 加 thala-init 監管 |
| A-R8 | 操作入口對等：啟動、停止、重啟、健康檢查、管理命令、同步憑證與 skill、初始化受管 repo、doctor、備份與還原、停止派工與恢復、磁碟守門；同 UID 下 exec-root、advance-target、m5 不適用，volume-key 改讀 Local 的 state marker |
| A-R9 | 憑證交付沿用「來源目錄 → 快取 → 逐 job 授予與撤銷」；job 的 UID 讀不到操作者家目錄下的任何憑證 |
| A-R10 | harness 的 CLI 與建置工具鏈安裝在 job 的 UID 讀得到、寫不到的位置，不依賴操作者家目錄 |
| A-R11 | **升級分兩種**（計畫 §17C、§17D）：(a) Core 的 release 切換——獨立的 promotion claim、切換前重驗核准的 identity、可退回；(b) 整體 runtime 升級（daemon、harness、系統相依）——先停止派工並等到進行中的 job 為零才替換。schema_compat 為 (7,7,7)，不向下相容；退回以升級前自動備份還原，換版後寫入的資料放棄，備份損壞時整套重裝是最後手段（Q23 更正版） |
| A-R12 | 自我開發的邊界（§17D）：candidate-test 的執行身分不能讀正式的狀態、不能連正式的 monitor socket、不能修改 stable release 與 release 指標。對不可變的 release 內容維持既有的唯讀存取 |
| A-R13 | 兩種部署的 doctor 與健康檢查都能分辨「不適用於此部署」與「失敗」；A-R4 的三項不屬於可標為不適用的項目。另有 owner 已接受的差異一類（例如同 UID 模式、Docker API 的 ack、consumer 可讀 DB），doctor 清楚列出，`doctor --strict` 不把它當成 error；A-R4 必要三項只有 owner 明確接受者可歸此類 |

### 3.2 設計先行要交出的內容（WP-A0）

1. **安全條件對照表**：M4 規格 §3.6 的每一項 → 直接部署的等效措施 → 對應的負面測試。沒有等效措施的項目單獨列出，交 owner 決定。
2. 特權模型與安裝布局：程式、設定、狀態、受管 repo、job 工作區、release、憑證快取各放哪裡；UID 範圍的選定方式與碰撞檢查。
3. harness CLI 的安裝與更新方式。
4. 行程監管的做法。
5. 部署種類分支的處理表：約 120 處逐類歸為「容器才有」「UID 隔離才有」「兩者皆有」，後兩類要讓直接部署走到。
6. 升級與退回的步驟、等待條件、schema 退回規則（A-R11）。
7. 彩排環境：獨立的前綴、UID 範圍與服務名稱，與正式環境其餘條件一致。
8. 測試矩陣：哪些測試在兩種部署都跑、哪些只在其中一種跑，各自在 CI 的哪個工作執行。

### 3.3 測試的歸屬

- 容器契約測試（把部署設為 `Container` 的測試）只在 image 內執行，由 CI 的 container 工作負責。
- 主機的 root-mode 測試只含 `Local` 部署適用的項目。#85 的後續修正就是把兩者分開。
- 直接部署新增的行為，在主機的 root-mode 測試補上對應項目。

- 同 UID 的 systemd 行為在拋棄式 systemd 容器內以非 root 使用者測試，或在 gb10 以獨立 instance 實跑（owner 12-16 Q20、Q33）；需要 root 的驗證一律在拋棄式 thala-* Docker 容器內做。

### 3.4 重驗清單（X7）

**(a) M6 同 UID 清單**：

- C8 四種情境各通過一次：Core 重啟；daemon 重啟且 init 保留 instance；整體重啟以 `systemctl --user restart` 更換 instance 並清空 run 目錄；升級切換 runtime。
- doctor 標示部署種類、同 UID 隔離模式及 owner 已接受的差異，同 UID 豁免標為 owner 已接受而非通過；Docker API ack 標為 owner 已接受，`doctor --strict` 通過。
- A-R4 必要三項各有處置與證據：非 root job、daemon 拒絕 root 同 UID、user unit 的 NoNewPrivileges；停用 provider，憑證來源與快取無 jev/key；既有測試證明證據缺漏、identity 不符或 schema 不相容時阻擋。Docker API 依 Q31 接受。
- 使用實際候選 release 升級與退回各一次，走過 0007 之後的 migration，驗證備份目錄超過保留數時較舊的非備份檔仍保留（#11）。

**(b) UID 隔離清單**：以下原有完整重驗移至 M7（§9.3；Q32）。已合併的 UID 隔離程式保留為可選模式並照常測試，包含 integrate 第 14 步 root 測試及 CI root-mode。

- C8 的四種情境（Core 重啟、daemon 重啟、整體重啟、升級）。
- UID 租約、逐 attempt 的 object 目錄與嚴格匯入、共用 object store 只有 Core 能寫。
- UID 回收的範圍：同一台主機上其他帳號的行程與暫存檔不受影響；UID 範圍被佔用時不使用該範圍（A-R3）。
- 憑證授予與撤銷、憑證來源變更的偵測；job 讀不到操作者家目錄的憑證（A-R9）。
- 隔離探針的檢查點。
- candidate-test 不能讀正式的狀態、不能連正式的 socket、不能修改 stable release 與 release 指標（A-R12）。
- 3.2 對照表的每一個負面測試，包含 A-R4 的三項。
- 升級與退回各一次，使用實際的候選 release（A-R11）。升級要走到含 migration 的實際路徑，並驗證：備份目錄中超過保留數、較舊的非備份檔仍然保留（#11）。

### 3.5 工作線

| 工作線 | 內容 | 執行者 |
|---|---|---|
| WP-A0（設計先行） | 3.2 的八項 | 主 agent 起草，對抗審查 |
| WP-A1 | CI 的主機 root-mode 步驟排除容器契約測試（#85 後續；已送件） | Thala |
| WP-A2 | 路徑改由部署設定推導（A-R6）；依檔案群拆分 | Thala |
| WP-A3 | 直接部署的安裝與啟動檢查（A-R1～A-R5、A-R7、A-R10）；依需求逐條拆分；UID 隔離專屬項目移 M7 | Thala |
| WP-A4 | 操作入口對等（A-R8、A-R13）；依子命令群拆分。含健康檢查的既有缺陷：DNS 回應慢時容器永遠不健康（#67）、啟動數小時後恆為「刷新逾期」 | Thala |
| WP-A5 | 升級與退回（A-R11）、自我開發邊界（A-R12）。含升級流程的既有缺陷：schema 範圍標籤寫死（#34）、升級後恢復派工常回維護中（#44）、非 M5 部署的升級與退回卡在 M5 的檢查（#70）、migration 備份後的保留清理會刪掉備份目錄裡不是備份的檔案（#11） | Thala |
| WP-A6 | 重驗清單（3.4 (a)）補齊測試 | Thala |
| WP-A-INT | **接線與端到端驗收**：兩種部署各自從零安裝 → smoke claim → 升級 → 退回，使用同一份 release 產物；直接部署採非 root 同 UID，在 gb10 主機以獨立 instance 與真實 harness 彩排（Q33） | 主 agent 執行彩排，Thala 修缺口 |
| WP-A7 | runbook：兩種部署的安裝、升級、退回、救援 | Thala |

## 4. 工作線 B：動態調度（#29）

### 4.1 計畫的約束

1. 訂閱逐一往下、API 計費的模型永遠最後（§17）。
2. 可用性判定只有一張表，discovery 與 fallback 共用（§17.2）。
3. 只有 agent 或基礎設施的失敗可以自動改派；程式、測試、審查的語意失敗不能靠換模型掩蓋（§11.8）。
4. 選定的模型必須等於實際執行的模型（C5）；每次跳過或改派都要在選模紀錄中寫明原因。
5. JEV 是判斷，不是 authority；本里程碑不新增 auto-adopt。既有的判斷採納與 fallback 分支維持原樣。
6. 不做付費探測（§17.2）。
7. 策略、守門線、模型名單都是資料，不寫死在程式裡。
8. 授權要求 reviewer 高於 builder 時，builder 階段必須保留可用的更高 tier reviewer（§13）；新的排序不得繞過這個檢查。

### 4.2 選模流程的固定順序（WP-B0 要落實）

1. 資格篩選：授權、可用性判定表、守門線（D2）。
2. builder 的 reviewer 保留檢查（約束 8）。
3. 策略排序（D1）與到期優先（D4）。
4. 既有的判斷詢問與採納；沒有可採納的判斷時取排序後的第一個。
5. 派工交易內的預留檢查；失敗時依原因等待或改派（D5）。

**單次 attempt 的凍結規則**：選模結果、策略版本與授權版本在寫入預留時固定。之後切換策略、暫時性授權到期或守門線變動：

| attempt 的狀態 | 處理 |
|---|---|
| 尚未預留（Ready） | 下一次推導依新設定重選 |
| 已預留、尚未啟動 | 釋放預留並重選，在同一個交易內完成；選模紀錄寫明原因 |
| 啟動中或執行中 | 不變動，照原綁定跑完 |

### 4.3 需求與驗收

| # | 需求 | 驗收 |
|---|---|---|
| D1 | 策略檔：fast、balanced、stable 三種，內容是資料；可在執行期切換並留紀錄 | 切換後尚未預留的 attempt 依新策略選模；已預留與執行中的依 4.2 的凍結規則；切換紀錄可查 |
| D2 | 額度守門線與並行格數：每個訂閱可設用量比例，到達後不再派該訂閱；每個訂閱的並行格數可在策略檔中依剩餘額度與到期時間分級設定，未設定時沿用固定值 | 到線後的選模紀錄寫明原因；預留量計入判斷，不會重複計算或超過守門線；剩餘額度跨過分級界線後，新的並行格數只影響尚未預留的 attempt（4.2 的凍結規則） |
| D3 | 額度可見性，只用免費訊號：claude 與 codex 沿用 job 輸出；agy 用其用量查詢命令；copilot 用其額度查詢端點。**判定與有效期沿用現行規則（§17.2 的表）並套用到所有來源，不新增門檻**。週額度：低於 10%（含用盡）是不可用狀態，重置時間已知時保留到重置時間，不因新鮮度上限到期而恢復可用；10% 以上的數值有新鮮度上限，過期即轉為未知；沒有重置時間的觀察套用新鮮度上限。5 小時視窗：只有耗盡才暫時不可用，保留到該視窗的重置時間（沒有重置時間時用現行的固定時限） | 每個來源各有「有效輸入解析出正確數值與重置時間」與「無效或缺欄位輸入轉為未知」的測試；反例一：週剩餘 5%、新鮮度上限已過、重置時間未到時仍不可用；反例二：週剩餘 50%、5 小時視窗剩餘 5%、未到守門線（D2）時仍可用；過期、缺重置時間、新舊觀察衝突各有測試；四個訂閱在沒有派工時查得到數值或明確的未知 |
| D4 | 到期優先與同級輪替：有到期日的額度先用；同級、同樣合格且沒有到期差異的候選，依策略檔的規則決定順序（例如剩餘比例較高者優先），不固定選同一個 | 兩個同級候選中，較早到期且仍有額度者先被選；沒有到期差異時，連續選模的結果符合策略檔的規則，選模紀錄寫明依據 |
| D5 | 改派，只限基礎設施類失敗（§11.8）：(a) 額度用盡的錯誤被辨識並改派（#88）；(b) 某訂閱滿格而另一個合格訂閱有空時改派，不等待。**可改派的失敗類別明列**：額度過低或用盡、模型不可用、模型不符、容量滿。語意類與 unknown 不自動換模型；改派不重置 claim 授權的總重試上限 | 三類正例各有測試（agy 額度用盡的實際輸出作為測試資料）；反例：語意失敗與 unknown 重試時不換模型；跨模型改派後總重試次數仍受授權上限約束 |
| D6 | 限流冷卻與登入失效 | 冷卻期間不派該訂閱；到期後恢復；真實 job 回報認證失敗後該訂閱標為不可用並有 doctor 紀錄；憑證更新後恢復。**限制**：過程中不發出任何付費探測呼叫 |
| D7 | 規模過大時拆分（#82）：授權允許時由 plan 宣告子 claim；不允許時請主 agent 拆分，不直接進 build | 兩種情境各有測試 |
| D8 | 每日用量快報與額度狀態查詢：各訂閱用量、改派次數、拆分次數、API 花費、策略版本 | 可由命令取得；數字與既有紀錄對得上 |
| D9 | 實戰表現資料：依 harness＋模型累積推進率、一次通過 gate 的比率、審查發現數，可查詢 | 資料隨 job 累積；**本里程碑只累積與顯示，不自動改變選模順序** |
| D10 | 暫時性授權的到期條件與自動還原（#25）；新增 harness 或模型的標準流程（#30） | 到期自動還原並留紀錄，對 attempt 的影響依 4.2 的凍結規則；runbook 完成 |

### 4.4 工作線

| 工作線 | 內容 | 執行者 |
|---|---|---|
| WP-B0（設計先行） | 策略檔與守門線的資料格式（含各角色的最低能力等級、模型名單資料化的去向）；4.2 的順序與凍結規則落在哪些程式位置；選模門檻與派工門檻一致（選模看剩餘、派工看剩餘扣預留的落差）；滿格改派的規則；選模紀錄要寫的原因種類（含 API 計費模型為何排在最後）；崩潰重播與並行競爭的測試設計 | 主 agent 起草，對抗審查 |
| WP-B1 | D3 額度可見性；每個來源一張 claim | Thala |
| WP-B2 | D5 的失敗辨識與改派（#88 已在 dogfood 進行中）、D6 | Thala |
| WP-B3 | D1、D2、D4 | Thala |
| WP-B4 | D7 拆分（#82 第一部分已在 dogfood 進行中） | Thala |
| WP-B5 | D8、D9 | Thala |
| WP-B6 | D10 | Thala |
| WP-B-INT | **接線與端到端驗收**：一張 claim 從選模、預留、啟動、收取到快報，途中依序遇到守門線、額度用盡改派、策略切換；選模紀錄與實際執行一致（C5），預留沒有重複或提早釋放 | Thala |

### 4.5 現行行為補記（2026-12-24）

主 agent 的補記，不是 owner 裁決；細節見 `docs/m6-design/wp-b0-dynamic-scheduling.md` §13。

- 4.2：同一交易內釋放並重選，只在有啟用策略時成立；沒有策略時是取代、再派工兩筆交易。重選的原因記在調度事件，不在後繼 job 的選模紀錄。凍結規則不含限流：provider 冷卻時，已預留與啟動中的 job 可能被取代。
- D5：限流不在可改派的類別內，依 D6 處理。冷卻期間，claude、codex、copilot 的工作有其他合格訂閱就依 4.2 改選，沒有時等到冷卻結束；例外是重做被 gate、審查或整合退回的 candidate，原模型只因限流或滿格不能派就等它，不換模型。「模型不符」目前沒有 adapter 會產生（`docs/m3-spec.md` 的 Q-28）。
- D6：agy 的限流以模型為單位，其他 agy 模型照常可派，因為錯誤訊息沒有說明範圍。

## 5. 工作線 C：monitor 補齊與 paulshaclaw 遷移

### 5.1 thala 端

| 工作線 | 內容 | 對應 |
|---|---|---|
| WP-C1a | 兩個唯讀 CLI：decision queue、單一 claim 的下一步（已送件） | #62 |
| WP-C1b | claim 的身分欄位 | #62 |
| WP-C1c | 結案資訊、最近結案查詢 | #62 |
| WP-C1d | job 結束時間、通知帶 job 參照 | #62 |
| WP-C1e | **host 端唯讀入口與權限邊界**：定義 consumer 的身分、傳輸入口與授權方式，兩種部署都可用 | #62 |
| WP-C2 | 受阻原因、等待原因、plan 採納失敗的結構化輸出（已送件） | #63 |
| WP-C3 | 結案後 status 投影更新（已送件） | #33 |
| WP-C5 | monitor 回覆帶出可辨識 DB 與 runtime 身分的值（現有欄位足夠就沿用） | §5.3 |
| WP-C1f | 唯讀資料表查詢 tables、table_rows | owner 2026-12-23 Q48 |

新欄位一律 additive。會改同一批 view 與協定版本的工作線依序進行，不並行。monitor 協定現在是 3（§0.3 第 1 項）；本節其餘工作線與 paulshaclaw 的 consumer 都以 3 為準。

**WP-C1e 的驗收**：consumer 以自己的身分可以查詢；不能直接讀 DB、不能送出任何寫入、不能取得 Core 的身分；主 agent 的回答與最終核准權限與它分開。同 UID 例外：consumer 與 Core 同 UID 時，只連 consumer 入口、寫入被拒、consumer 程式不使用 Core 憑證；OS 層可讀 DB 是 owner 接受的差異（Q30 Q-D）。consumer 以 owner 帳號加入專屬群組，授權只用群組檔案權限，容器部署可 bind mount 唯讀 consumer socket（Q-A、Q-B、Q-C）；SO_PEERCRED 留 M7。其他模式不得以讓 consumer 用 Core 或 root 身分執行達成連線。

owner 要求 Thala DB 的狀態都能在 paulshaclaw 看到（Q48），因此 consumer 可以經 consumer 入口讀到全部資料表的內容（volume_set_key 除外）；WP-C1e 的「不能直接讀 DB」仍指不能開啟 DB 檔、不能執行自己的 SQL，寫入一律被拒的要求不變；協定維持 3。

### 5.2 paulshaclaw 端（主 agent 直接修改）

**寫入入口（全部停用，回覆明確訊息，不產生任何請求、不觸發任何舊服務）**

1. `core/daemon.py` 的 `dispatch`。
2. `core/daemon.py` 的 `/manager tick`。
3. `cockpit/app.py` 的 manager tick 動作。

**啟動入口（全部要能在沒有 cortex 套件的環境啟動，且不安裝、不啟動 cortex）**

1. 套件入口：cockpit、bot、core daemon、launcher、`psc`。
2. `scripts/start.sh`。
3. `scripts/cutover-to-planes.sh`（移除 cortex 的安裝與服務步驟，或整支退役）。
4. `scripts/release-artifacts.sh` 的發行檢查。

| 工作線 | 內容 |
|---|---|
| WP-C6 | cockpit JOBS 面板改以 claim 為中心，背景輪詢 thala monitor（paulshaclaw#393） |
| WP-C7 | bot 的狀態查詢改接 thala monitor |
| WP-C8 | 三個寫入入口停用 |
| WP-C9 | 四類啟動入口移除 cortex；移除 `pyproject.toml` 的 pin 與相關測試 |
| WP-C10 | 測試：X4 的逐入口驗證、§5.3 的四個情境、thala 不可用時顯示降級而不當掉 |

### 5.3 consumer 的狀態恢復契約（X5）

查詢是 authority，事件只是提示（計畫 §15.1、§15.2）。consumer 的正確性不依賴事件不遺失。

| 情境 | 必須的行為 |
|---|---|
| consumer 重啟或查詢中斷，cursor 仍有效 | 以 `events(after_cursor)` 取回保留期內的事件；重複收到同一事件時處理結果不變 |
| cursor 已過期（`CursorExpired`） | 丟棄 cursor，重新查詢 status 與 decision queue 取得完整狀態，再從目前的序號接續 |
| DB 或 runtime 的身分改變（例如交接後的新 DB） | 視同 cursor 失效，處理同上；不得拿舊 DB 的 cursor 去查新 DB |
| 處理事件後、保存 cursor 前當掉 | 重啟後重播同一批事件，結果與只處理一次相同 |

契約的範圍：保留期內的事件可重播；已被清理的歷史事件不保證取回，由重新查詢 authority 補足狀態。

## 6. 工作線 D：汰換與安裝（交接日的單一流程）

### 6.1 規則

- 交接日只有一個流程：計畫 §19.1 的十七步，由 installer 執行，**一份 journal、一把 replacement 鎖**，順序不得調換。§7 不另外安裝。
- 安裝目標是 gb10 的直接部署正式環境（非 root 同 UID，以 owner 帳號 uid 1000 執行，user 層 systemd 加 linger；owner 12-16 Q25、Q30～Q32）。9900X 留給 serialwrap，不在 M6 交接範圍。installer 的安裝步驟要支援直接部署（與 §3 一起設計）。
- installer 的執行引擎與真實 adapter 必須在交接日使用的版本中可用（現在的 release 版不含）。接線方式由 WP-D1 提出：例如專用的 installer 產物，由 owner 在交接日明確啟用。
- 刪除只依**允許清單**。清單由 2.1 的候選清單整理而成，寫進 adapter 的設定並送審；清單外的路徑一律不碰。
- 允許清單的每一項都要附兩個證據：它屬於 cortex；沒有其他使用者。有其他使用者時只有兩種處置：遷移到不依賴 cortex 的做法，或經 owner 核准後退役那個使用入口（例如移除或改寫那個測試、腳本）。兩種都要在完成後證明它不再依賴待刪項目，才算「沒有其他使用者」。owner 接受風險不能代替這個前提。與其他程式共用的目錄只列其中屬於 cortex 的項目，不整個刪。
- gb10 判斷金鑰位於 `~/thala-host/creds/jev/key`，產生來源待查，`cortex-manager.env` 是否含該金鑰未查。判斷服務金鑰的來源要先搬到不屬於 cortex 的位置，並確認 Thala 的憑證同步與編排腳本都改讀新位置，才能把原來的環境檔列入允許清單。
- 哪些位置是 authority，在 WP-D1 依 cortex 的程式確認。不得以檔案時間推論「沒有進行中的工作」。
- 不建 fence（owner 12-05：「不修補，cortex棄用。」；§0.3 第 12 項）。停止與停用要涵蓋 2.1 的全部復活途徑，以及所有已知的建立與修改入口；刪除前的防護是第二次 scan 與「writer 無法復活」的確認。
- 只服務 cortex 的維運入口（canary、batch 與舊維運腳本），逐支確認 Thala 有沒有對應的入口：有就改名並改接 Thala；沒有就列入允許清單移除；Thala 做不到、屬於 hippo 的部分，到 hippo repo 開 issue（owner 12-05）。
- `hippo-adoption-bro-watch` 保留並改接 Thala（owner 12-05）：它的腳本先搬出 `~/.agents/state/`，改為讀 Thala 的 monitor；監看對象由 WP-D1 定出、送 owner 確認。改接完成前，它不得阻擋其他項目的清理。gb10 沒有此 watcher，本條在 gb10 不適用。
- 第二次 scan 有任何一項不為零就停止並保留全部資料；沒有強制略過的選項。

### 6.2 十七步的責任與失敗處理

| 步 | 內容 | 失敗時 |
|---|---|---|
| 1～9 | 取得鎖、停用 cortex 的全部入口並確認停用生效（原計畫的第 2、3 步建立與驗證 fence，依 §0.3 第 12 項改寫，步號不變）、停止舊服務、等待確認、第二次 scan、驗證四項為零、確認 writer 無法復活。gb10 先停 psc 或設 `PSC_MANAGER_DISABLED=1`，先停 user 層 `cortex-manager.timer`，再停 `cortex-manager.service` 與 `cortex-monitor.service`，處理 linger 下的開機復活；撤銷兩個 cortex console 與 paulshaclaw venv 內套件的讀取。沒有 system 層與 privileged 程序 | 停止；保留全部舊資料；可以重新啟用舊服務回到原狀 |
| 10～11 | 依允許清單刪除、驗證不存在 | **不可回頭**。中斷後只能從 journal 記錄的位置繼續刪除與驗證，不得重新掃描後擴大範圍 |
| 12～15 | 安裝 Thala（直接部署）、初始化乾淨的 DB、doctor、正式 smoke claim。直接部署為非 root 同 UID（user unit），十七步全以 owner 帳號執行、不需 root；第 14 步 doctor 預期隔離模式為同 UID，owner 已接受的差異（同 UID 模式、Docker API 的 ack、consumer 可讀 DB）不算失敗，`doctor --strict` 只拒絕 error；第 15 步 smoke 使用 `same_uid_opt_in=true`。第 14 步的 doctor 之後、第 15 步之前，執行 §8 表中「安裝後驗證」欄的各項檢查 | 從 journal 續跑。**已建立的正式 DB 不得重新初始化**；安裝或安裝後驗證失敗時維持不開放送件，修正後續跑同一步 |
| 16～17 | 開放送件、釋放鎖 | — |

第 10 步之前，舊的 Thala 容器必須已依 §6.4 退役。journal 須先有 owner 對最終固定清單與交接開始時間的兩筆簽核（§1.5）。交接後重開機驗證須確認 Thala 的 user unit 經 linger 自動起來，cortex 沒有起來。重開機驗證依 12-23 Q45 改為自啟動檢查（§11.2）。

### 6.3 git 的清理契約

cortex 在各受管 repo 留下的 worktree 登記與分支不會隨目錄刪除而消失。

- WP-D1 逐 repo 列出：cortex 建立的 worktree 登記、完整的 ref 名稱、建立者的證據（cortex 的狀態紀錄，不以名稱前綴推定）、目前指向的提交。
- 刪除前核對每個 ref 仍指向清單記錄的提交；有變動就停止，不刪。
- 清單以外的 ref 與 worktree 一律不碰。
- X3 分別驗證三件事：目錄不存在、worktree 登記已移除、清單上的 ref 已移除。

### 6.4 舊 Thala 環境的退役與保存

gb10 的舊 Thala 環境為容器 `thala-runtime`（`RestartPolicy=unless-stopped`）及四個 volume：`thala-state`、`thala-git`、`thala-claim`、`thala-releases`；另有 `~/thala-host` 下 creds、config、skills 三個唯讀 bind。主機沒有其他 Thala 安裝物或 unit；docker 群組即可操作，不需 sudo。第 4 步取消自動啟動以 `docker update --restart=no` 執行後停止容器。

現有的 Thala 容器在交接日之前是 dogfood 環境。「停止派工」不夠：drain 之下 submit、decide、cancel 仍被接受，Core 仍會推導與收取。

**退役順序**（交接日第 10 步之前完成）

1. 阻擋新的寫入：不再接受送件、回答與取消。
2. 確認進行中的 job、未對帳的 git 操作、merge queue 都是零；所有 claim 已結案。
3. 取得一致的備份。
4. 停止容器，並取消它的自動啟動。
5. consumer 改指向新的正式環境（切換時依 §5.3 處理身分改變）。

**保存範圍**（計畫 §17F.7：只有 SQLite 裡的提交雜湊不等於保留了產物）

- DB 備份。
- 受管 repo 的物件與 candidate、ship 的 ref。
- evidence 引用的檔案。

保存後要做讀回驗證：隨機抽取已結案 claim 的 candidate 與 evidence，確認能從保存物讀出。原有的 volume 在讀回驗證通過後移除，不另外請 owner 確認（owner 12-05 裁決）；保存物的保留期不短於計畫對 candidate 的保留期。保存物不匯入新的正式 DB。

### 6.5 工作線

| 工作線 | 內容 | 執行者 |
|---|---|---|
| WP-D1（設計先行） | cortex 的 authority 位置、建立與修改入口、復活途徑的完整清單；**cortex 的程式、狀態與環境檔的全部使用者及各自的處置**；允許清單（逐項附歸屬與使用者的證據）；git 清理清單（6.3）；installer 引擎與 adapter 的接線方式；直接部署的安裝步驟 | 主 agent 起草，對抗審查 |
| WP-D2 | 真實 cortex 的 legacy adapter；以真實目錄結構的 fixture 重跑 C9-R1、C9-R2 與既有的 C9 測試 | Thala |
| WP-D3 | installer 接線：執行引擎可用、安裝目標支援直接部署、journal 續跑與「不重新初始化正式 DB」的測試 | Thala |
| WP-D4 | 舊 Thala 環境的退役與保存（6.4）的命令與測試 | Thala |
| WP-D5 | 唯讀演練：在真實環境只執行盤點與 scan，輸出報告，不做任何變更 | 主 agent（不需簽核） |
| WP-D6 | 交接日執行（6.2） | 主 agent，owner 簽固定清單與開始時間（§1.5） |

## 7. 工作線 E：交接

### 7.1 交接日與之後

1. 前置：工作線 A、C、D 的交接前項目與 §8 各項的「交接前」部分都完成並有證據；dogfood 的 claim 全部結案、併入 M6 整合分支並通過本機驗證（§8A 的 G-R3）；彩排通過（WP-E2）；舊 Thala 環境已退役（§6.4）。
2. 執行 §6.2 的十七步。第 15 步的正式 smoke 通過後寫入 handoff marker，再進行第 16 步開放送件。
3. 開放送件後，送出兩張同 repo 的 claim 做 merge queue smoke（X9）。
4. X1～X12 都有證據後，依 §8A.4 的順序開出關 PR、合併、等合併後 `main` 的 CI 結束並處置，X13 成立後宣告 M6 出關。（12-23 Q41 起不等 GitHub CI，見 §8A.4）

### 7.2 handoff marker（WP-E1）

- 定義存放位置、寫入條件與寫入後的行為；可由命令查詢。
- 寫入條件（全部成立才寫，否則拒絕）：
  - 計畫 §17E.2 的三項：MVP qualification 已通過（M5 出關紀錄）、replacement install 完成（§6.2 的第 1～14 步）、正式 smoke 通過（第 15 步）。
  - X2、X4、X5、X6、X7 的證據已登記；X12 的交接前部分已登記，安裝後驗證在第 14～15 步之間通過；X13 在交接日使用的版本上成立（以 §8A.4 的交接時點證據為準）。
- X9（merge queue smoke）與 X10（動態調度）不是 marker 的條件，是出關條件（§0.3 第 8、9 項）。

### 7.3 交接後的規則（§17E.3）

- 主 agent 選題、送件、監看、回答問題、最終核准；不直接實作一般 roadmap。
- 直接提交只限 bootstrap 救援，必須留介入紀錄並補一張事後 claim。
- 交接後第一張一般 claim 依 §17E.4：由 Thala 重新盤點 M7、M8 的未完成項與 §9 的交接後佇列，排成可執行的 claim，交主 agent 確認。merge queue smoke 的兩張不算在內。

### 7.4 工作線

| 工作線 | 內容 | 執行者 |
|---|---|---|
| WP-E1 | handoff marker | Thala |
| WP-E2 | 交接日的 runbook 與彩排：在彩排環境以 cortex 的 fixture 與一個拋棄式的舊 Thala 環境，走完 §6.2 的十七步、§6.4 的退役與保存、merge queue smoke | 主 agent |

## 8. 工作線 F：出關前必修的缺陷

每一項分成兩段驗收：交接前在 repo 與彩排環境完成的部分，以及正式環境安裝後、寫入 marker 前要做的驗證（在 §6.2 的第 14～15 步之間執行）。

| 項目 | 交接前 | 安裝後驗證 | 對應 |
|---|---|---|---|
| 主 agent 可核准 gate 變更 | 實作與測試（已送件） | — | #31 |
| ship gate 執行 test-support 測試 | 程式已由 dogfood 完成；Thala 內無法核准 gate 變更，owner 12-04 裁決改由下一個回 main 的 PR 核准。12-05 起不逐批開 PR，改在對話中核准（§8A 的 G-R4），並依 WP-G2 生效 | 新環境受管 repo 的 integration gate 定義是 revision 3，gate 逾時的設定值與 owner 簽核的一致 | #84 |
| git 自動 gc 後共用 object store 的權限 | Thala 自己的 git 呼叫已關閉自動 gc（已在 v0.0.1）。剩餘：確認 job 在 worktree 自行執行 git 時不會觸發，補上測試；builder 在提交前執行 repack 會清掉預建的 object 目錄（#43） | 新的正式環境上，受管 repo 的物件權限符合規定，重啟一次後 daemon 正常啟動 | #43、M5 出關報告第 5 節 |
| plan 出錯欄位的保存與顯示 | 實作與測試 | — | #80 的第二部分 |
| agent job 自己執行 cargo 時沒有套用 gate 的建置環境 | 磁碟用量的上限；每個 agent job 最多 8 條編譯與測試執行緒（owner 12-05 裁決） | 正式環境的設定值是 8 | #32 |

## 8A. 工作線 G：成果整合與回 main

> 來源：owner 2026-12-05「M6 有處理 preflight-ci 的問題嗎？github-ci trigger 太兇了。」「是否能維持跟 M5 一樣的方式，出關再開 PR merge？」「把這題加入 M6 plan，重新討論讓 astra 對抗。」「有考慮過 DRY KISS YAGNI 嗎？」
> 事實資料不在規格重抄，放在編排目錄 `m6/spec-review/ci-main-failures-20261205.txt`。G-R1 與 §11 第 10～13 項已由 owner 12-05 裁決。

### 8A.1 問題

1. **CI 觸發太多。** 逐項合併其實發生在 Thala 的 merge queue（受管 repo 的目標分支，一次一張；計畫 §7.6），GitHub 上沒有逐張的 PR。CI 的執行來自主 agent 把成果逐批開 PR 送回 `main`：12-03～04 兩天共 34 次；每合併一次，linux、container、windows 各跑一次（各次的耗時見資料檔）。
2. **`main` 的 CI 一直是紅的。** 12-03 以來四次全部失敗；#21 的 `m5_jpv8` 四次都失敗，另有兩個測試各失敗兩到三次。
3. **受管 repo 的 integration gate 不跑 test-support 測試**，這類測試在 Thala 內沒有防護；12-05 因此漏掉一個必然失敗的測試，要靠主 agent 的本機驗證才抓到。補上它的 revision 3（#84）已經做好，但 Thala 內核准不了 gate 變更，還沒生效。

### 8A.2 規則

- **G-R1 出關才開 PR。** M6 期間不開 PR、不推 `main`。Thala 合併的成果由主 agent 匯入本機的整合分支，並推到 `backup/m6-integ` 備份。`tests.yml` 只在 PR 事件與 push 到 `main` 時觸發，所以這些動作都不會跑 CI。出關時開一個 PR。
- **G-R2 整合分支只放 Thala 合併的成果。** 主 agent 不在上面改程式；changelog 的整併留到開出關 PR 之前做一次。唯一的例外是 Thala 自己核准不了、經 owner 核准的變更（目前只有 #84）：核准後，在 Thala 沒有未結案的 claim 時，把受管 repo 的目標分支快進到整合分支（沿用 12-04 的程序，只允許快進），讓兩邊回到同一個提交。12-23 的兩個例外見 §11.2 Q53、Q54。
- **G-R3 本機驗證沿用既有的工具，只補 gate 沒做的。** 推備份、開 PR、定交接候選版本之前執行。
  - 要跑的內容：`tests.yml` 的 linux 工作的各個驗證步驟，加上既有的 policy 檢查。只省略同一棵程式樹、相同組態、而且已經有成功 gate 證據的檢查；組態不同的（例如只測 `thala-daemon` 的 test-support 測試、test-support 的 clippy）不能當成 gate 已經涵蓋。
  - 用既有的 preflight 與 repo 的 `scripts/gates.sh`；不另做新的入口。
  - root-mode 的補驗在既有的拋棄式隔離環境（容器）內，以候選版本執行 CI 那一步對應的全部測試；不得把 CI 步驟裡建立帳號、改權限、安裝探針的動作直接套到正式主機。
  - 每一步的輸出存檔。在 Thala 沒有執行中的 job 時執行，期間不送新的 claim。
- **G-R4 核准與追蹤。** 原本約定在 PR 上請 owner 核准的事，改在對話中當批核准並留紀錄。修正已在整合分支的 issue 保持 open，出關 PR 合併時才關閉。

### 8A.3 要做的事

| 項目 | 內容 | 完成的判定 |
|---|---|---|
| WP-G2：#84 生效 | owner 已核准（12-05，§11 第 13 項；逾時 7200 秒）→ 依 G-R2 把 gate revision 3 與它帶出的一行測試斷言修正同步到受管分支，同一批調高 gate 逾時 → 送下一張 claim | 那張 claim 的 ship gate 證據，定義識別碼是 revision 3，並在逾時內完成。記下實際耗時；逾時值不合適就再請 owner 調整 |

沒有其他新的工作線。`main` 上常失敗的測試，owner 12-05 裁決在出關前修（§11 第 12 項）：每項一張一般 claim；查不出原因的，交 owner 決定是否隔離。

### 8A.4 與交接、出關的關係

- 交接用的版本從整合分支建出，和 M5 用 RC 一樣，不必先回 `main`。X13 在交接時以 Thala gate 與本機驗證的結果為證據；出關時再加上出關 PR 與合併後 `main` 的 CI 結果。
- 出關的順序：X1～X12 有證據 → 開出關 PR，合併前加 label 跑一次 windows → 失敗項分類處置 → owner 合併 → 等合併後 `main` 的 CI 結束並處置 → 宣告出關。合併後才出現、必須修的失敗，另開補修 PR。
- 12-23 起（owner Q41、Q44）不跑 GitHub CI，取代上面兩點中 CI 與 windows 的部分：出關版本的回歸證據是本機的完整驗證（G-R3 的 linux 工作各步與 policy 檢查）、本機執行的 container 工作，以及在另一台 amd64 主機重跑同一版本的結果；Windows 原生測試移到 M7。出關的順序為：X1～X12 有證據 → 上述驗證完成、失敗項分類處置 → 開出關 PR → owner 合併 → 宣告出關。

## 9. 待辦分流

分流對象：2026-12-04 thala repo 全部 open issue（69 張），以及編排目錄 `m6-backlog` 的每一項。每張 issue 只出現在一類。

### 9.1 A 類：M6 出關範圍

| 工作線 | issue | `m6-backlog` 中沒有 issue 的項目 |
|---|---|---|
| A 直接部署 | #11、#34、#44、#67、#70、#85 | health 恆為刷新逾期；CI root-mode 步驟的結構 |
| B 動態調度 | #25、#29、#30、#82、#88 | 策略檔；同級模型輪替；依剩餘額度與到期時間調整並行格數；各角色最低能力等級；選模紀錄的原因；容量不足只等不改派；額度可見性；選模與派工門檻不一致；額度快照過期後可派工；量測名單資料化；每日用量快報；實戰表現資料；API 計費模型的選用順序 |
| C monitor 與 paulshaclaw | #33、#62、#63 | paulshaclaw consumer 遷移 |
| D、E 汰換與交接 | — | 本規格 §6、§7 |
| F 必修缺陷 | #31、#32、#43、#80、#84 | git 自動 gc 的權限 |
| G 整合與回 main | #21（#84 的生效在 WP-G2） | `main` 上常失敗的 `c8_d3_automatic_restore…`、`c8_confirm_absent…`（§11 第 12 項） |

### 9.2 B 類：交接後佇列（由 Thala 以 claim 執行）

| 主題 | issue | `m6-backlog` 中沒有 issue 的項目 |
|---|---|---|
| 退回與修復 | #35、#36、#38、#40、#41、#46、#60 | builder 回報 plan 或 spec 有問題；偵測原地打轉；修 bug 類 plan 的根因欄位；對進行中的 claim 修訂 spec 後無限重新規劃；無變更卻回報完成的偵測；job 環境的 git 變數被測試繼承 |
| 審查 | #26 | reviewer 要求審查後才會產生的 gate 證據而形成死結 |
| gate 與測試 | #17、#18、#27、#28、#42 | — |
| CI 穩定性 | #61 | 時序類測試；建立可執行檔後立刻執行的失敗；以命令列判斷替身行程的競態；Windows 的時序上限；runner 映像檔漂移；外部套件來源失敗；外連擷取停止路徑在 CPU 吃緊時誤判；測試檔的全域鎖把測試序列化 |
| 效能與資源 | #22、#23、#24 | Core tick 耗時 |
| 卡住偵測 | — | idle 與同 stage 過久；子 claim 等待父整合的告警 |
| 並行開發 | — | ship 衝突時的修補迴圈；`CHANGELOG.md` 並行衝突 |
| 營運與 CLI | #7、#8、#9、#10、#12、#13、#14、#15、#16、#19、#20、#68 | — |
| 量測 | #39、#45、#47 | pair-run 自動化；修訂 spec 的命令納入命令分類表，並與核准 spec 變更的回答銜接；取樣工具的自我測試；判斷服務的四個相鄰缺陷；成本、重工與介入的後續；**量測與測試工具相對原始需求的精簡評估（owner 2026-12-02 提出）**；範圍外失敗的處置規則 |

### 9.3 C 類：其他里程碑

| 項目 | issue | 里程碑 |
|---|---|---|
| UID 隔離直接部署的完整重驗（system unit、A3-11 root 部分、a3uidexcl-b3x、A6 UID 矩陣、UID 彩排、root 啟動器） | — | M7（Q32） |
| 判斷服務在直接部署的接線（A2-4） | — | M7 |
| Container 部署 Docker 探測失敗停派（a3dockerct） | — | M7（Q34） |
| 同 UID 的 Docker API 專屬帳號加固 | — | M7（Q31） |
| 多 repo 並行與多 repo merge queue | #66 | M7 |
| 跨 repo 與非 git 交付、大型證據、實體裝置與 HIL、敏感資料分級 | #48、#49、#50、#51、#52、#53、#54、#55、#57、#58、#59 | M7 之後 |
| 遠端主機對接 API | — | 契約在 M6 之後定，實作在 M8 |
| serialwrap 試點 | — | M7（§11 第 9 項） |

### 9.4 D 類：已完成或待核對後關閉

| 項目 | issue | 狀態 |
|---|---|---|
| Core reconcile 的 Ready 競態 | #87 | 已合併到 `m6-dogfood`，回 main 後關閉 |
| planner 輸出無法解析時停住 | #56 | 多數已由 #80 的修正涵蓋，核對後關閉或縮小範圍 |
| M5 的 T1 修正包 | #37 | 核對是否已全部進 main |
| harness 版本 pin 的討論 | #65 | 已由不鎖版的修正處理，核對後關閉 |
| 正式 DB 損毀與救回的事故紀錄 | #69 | 紀錄用，不是工作項目 |
| 撤回的 claim 佔住 merge queue；copilot 的 JSON 問題；copilot 改用新模型；CI 後段步驟從未執行；runner 釘版 | — | 已完成，從 `m6-backlog` 移除 |

### 9.5 2026-12-05 新增的項目

9.1～9.4 的分流對象是 12-04 的 open issue 與待辦清單。12-05 新增的如下。

| 項目 | issue | 分類 |
|---|---|---|
| 外連擷取 stop 路徑在 CPU 吃緊時誤判 | #90 | D：修正已在整合分支，出關 PR 合併時關閉 |
| agy 結構化錯誤擷取假設的事件形狀與真實輸出不符 | #91 | B |
| 最終核准回答 reject 後 claim 不結案、繼續佔住 merge queue（可用撤回代替） | 無 | B |
| candidate 修改規格原則條文、放寬 lint 或 gate 定義時沒有升級給主 agent | 無 | B；交接前由送件的共同限制與主 agent 的最終核准把關 |
| test-support 的 release fixture 把 schema 7 寫死，第一個正式的新 migration 會撞號 | 無 | A：第一個需要新 migration 的工作包的前置 |
| #31 的核准紀錄先沿用既有的 decision 種類；專用種類等有正式的新 migration 時再評估 | #31 | A（F 必修缺陷，沿用 9.1） |
| 受管 repo 的目標分支自動送上 GitHub（計畫 §22.1 的未決事項） | 無 | C：未排入里程碑；M6 由主 agent 匯出（§8A） |
| 本機驗證做成 repo 內的正式入口；preflight 不保存測試輸出（preflight 在另一個 repo） | 無 | B |
| image 建置遇到外部套件來源的暫時性錯誤時重試（四次 CI 中出現一次） | 無 | B |

## 10. 派工

### 10.1 拆分規則

§3～§8 的表是工作線。派給 Thala 之前，每條工作線拆成 claim，每張 claim：

- 只處理一個契約；大約改 2～5 個檔、2～4 條驗收。
- 會改同一批型別或同一個版本號的 claim 依序進行，不並行。
- 每條工作線的最後一張是接線與端到端驗收（WP-A-INT、WP-B-INT；C 線是 WP-C10；D、E 線是 WP-E2 的彩排）。

### 10.2 批次

| 批次 | 內容 |
|---|---|
| 1（已開始） | 設計先行三份：WP-A0、WP-B0、WP-D1。Thala：WP-A1、WP-C1a、WP-C2、WP-C3、#31（12-04 已送件）。主 agent：WP-G2 |
| 2 | 依設計結果：WP-A2～A6、WP-B1～B6、WP-C1b～C1e、WP-C5、WP-D2～D4、WP-E1、§8 其餘各項。主 agent：paulshaclaw 的 WP-C6～C10 |
| 3 | 接線與彩排：WP-A-INT、WP-B-INT、WP-A7、WP-D5、WP-E2 |
| 4 | 交接日：WP-D6；之後 merge queue smoke；X1～X12 有證據後開出關 PR（§8A.4） |

## 11. owner 裁決（2026-12-05）

owner 逐項裁決，原話記在編排目錄的裁決紀錄。標「與建議不同」的三項，已改寫對應的條文。

1. **交接不等動態調度做完。** handoff marker 的條件是計畫的三項加上直接部署、consumer 與必修缺陷的證據；動態調度擋的是 M6 出關（§7.2、X10）。
2. **W-1 併入 M7 的 Windows 端到端驗證，M6 不做**（§0.3 第 10 項）。
3. **直接部署允許退為同 UID 執行**（與建議不同）。UID 隔離的條件不滿足時退為同 UID，doctor 標示目前的隔離模式；同 UID 模式是 owner 接受的差異（A-R2、A-R3、X7、§3.4）。
4. **登入失效不做付費探測**，只看真實 job 的失敗（D6）。
5. **實戰表現資料在 M6 只累積與顯示**，不自動改變選模順序（D9）。
6. **語意失敗重試用盡後不自動換模型**，維持受阻並交主 agent（計畫 §11.8）；#60 在交接後佇列。
7. **舊 Thala 環境的保存物與 volume，讀回驗證通過後即移除**，不另外請 owner 確認（與建議不同；§6.4）。
8. **每個 agent job 最多 8 條編譯與測試執行緒**（與建議不同；#32，§8）。
9. **serialwrap 試點不在 M6，移到 M7**（§1.3、§9.3）。
10. **出關才開 PR（G-R1）**，整合分支推到 `backup/m6-integ` 備份（§8A.2）。
11. **交接日前跑一次 CI 檢查點**：對交接候選版本開 draft PR、加 `ci:windows` 的 label，等 linux、container、windows 都有結果後關閉，不合併。（12-23 Q41 起由本機驗證代替，不再開 draft PR 跑 CI。）
12. **`main` 上常失敗的測試在出關前修**：#21 的 `m5_jpv8`、`c8_d3_automatic_restore…`、`c8_confirm_absent…`；兩個 s16 在 #87 的修正上 CI 後仍失敗時也列入。每項一張 claim，查不出原因的交 owner 決定是否隔離（§8A.3、§9.1）。
13. **#84 生效**：integration gate 改為 revision 3、它帶出的一行測試斷言修正、gate 逾時由 3600 秒調到 7200 秒。這一批正式環境寫入已簽核，在 Thala 沒有未結案的 claim 時依 G-R2 同步；第一張跑完後依實測再請 owner 定逾時值（WP-G2）。

### 11.1 owner 裁決（2026-12-16）

- Q25：gb10 交接，停用並清除 cortex，直接部署成為正式環境，現行 Docker 版依 §6.4 退役；9900X 留給 serialwrap，不在 M6（§0.2、§1.2）。
- Q26：gb10 的 paulshaclaw 照規格遷移（§1.2、§5.1）。
- Q30：consumer 以專屬群組權限授權，容器可唯讀 bind mount socket；SO_PEERCRED 留 M7，同 UID 可讀 DB 為接受的差異，正式直接部署採非 root 同 UID（§1.2、§3.1、§5.1）。
- Q31：owner 接受同 UID job 經 Docker 取得主機 root 等效權限，設定 ack 並由 doctor 標示；專屬帳號加固留 M7（§3.1、§9.3）。
- Q32：UID 隔離完整重驗移 M7，X7 改驗同 UID 存活、必要安全處置及 doctor；既有隔離模式保留（§1.2、§3.4、§9.3）。
- Q33：A-INT 直接部署在 gb10 主機以獨立 instance 和真實 harness 彩排（§1.2、§3.3、§3.5）。
- Q34：Container 部署的 Docker 探測失敗停派移 M7（§1.3、§9.3）。
- Q23 更正版：schema_compat (7,7,7)，不向下相容；退回還原升級前自動備份，放棄換版後寫入資料，備份損壞才以整套重裝為最後手段（§3.1）。

### 11.2 owner 裁決（2026-12-23）

- Q41：不跑 GitHub CI，改以本機 preflight-ci（本機完整驗證）為準（§8A.4、X13）。
- Q44：Windows 原生測試移到 M7，不列入 X13（§8A.4）。
- Q45：不以重開機作為出關條件，改確認開機自啟動的程序已由 cortex 換成 Thala：cortex 的自啟動項目與執行中的程序都是 0；Thala 的 user unit 為 enabled、active，由 default.target 帶起，且 linger 已開啟（X3、§6.2）。
- Q51：受管的同 UID 直接部署中，授權含 `same_uid_opt_in` 的 Claude job 以 `bypassPermissions` 啟動，owner 接受 job 可用部署帳號執行任何命令的差異；詳見 `docs/m6-design/wp-a0-direct-deploy.md` §4.3。
- Q53：受管的同 UID 直接部署（`deployment=local`、`managed_release=true`，且 claim 授權 `same_uid_opt_in`，於派工與 launch 時判定）採信 `ship_required` gate 的證據，通過與失敗都與容器部署相同。修訂 2026-10-10 裁決 3（`docs/m3-spec.md` §14.5 第 3 項、§6.9.2）；未受管的 Local 與開發、測試用的同 UID 執行維持不採信。
  接受的差異：job 與 Core 同一帳號，理論上可以改寫 gate 結果；結果仍標 `isolation=same_uid_opt_in`，doctor 列為 owner 已接受。補償措施：主 agent 在核准每個 ship candidate 前，於另一份 checkout 獨立重跑檢查。
- Q53、Q54 的例外：讓直接部署能自行合併的兩個修正（採信同 UID 的 `ship_required` 證據、gate 執行期間回收孤兒程序）由主 agent 直接提交到受管分支，因為 Thala 當時無法自行合併任何變更。修正的例外只限這兩個，之後的變更一律由 Thala 合併。出關整併另計：把 GitHub `main` 併入並補上 `CHANGELOG.md` 摘要的 merge commit，經 owner 同意後直接快進受管分支；除 `main` 已有的內容、變更摘要與本條說明外，不得有其他變更，快進後的版本就是出關版本，要有完整的驗證紀錄。出關整併的事後審查通過（claim：`dogfood-b1-exitreview`）。

## 12. 下一步

1. #84 生效（WP-G2）：目前在 Thala 的 claim 結案後，依 G-R2 同步，並調整 gate 逾時。
2. `main` 上常失敗的測試各送一張 claim（§11 第 12 項）。
3. 本規格提交到整合分支，隨出關 PR 進 main。
4. 批次 1 的三份設計（WP-A0、WP-B0、WP-D1）開工；WP-A0 依 §11 第 3 項寫入同 UID 模式。

## 13. 審查紀錄

### 13.1 第 1 輪（r1；high 10、medium 11）

| 發現 | 嚴重度 | 處置 | 落點 |
|---|---|---|---|
| F1 paulshaclaw 另有兩個 tick 寫入入口 | high | 採納 | §2.2、§5.2 |
| F2 啟動腳本會安裝與啟動 cortex | medium | 採納 | §2.1、§2.2、§5.2、X4 |
| F3 C9 與交接重複安裝；release 版沒有 installer 引擎 | high | 採納 | §6.1、§6.2、WP-D3 |
| F4 merge queue smoke 與 marker 形成循環 | high | 採納（調整順序） | §0.3 第 9 項、§7.1 |
| F5 舊 Thala 容器只停止派工仍可寫入 | high | 採納 | §6.4 |
| F6 只備份 DB 會失去 candidate 與 evidence | high | 採納 | §6.4 |
| F7 UID 回收可能波及主機其他服務 | high | 採納 | A-R3、§3.4 |
| F8 相同能力不等於相同隔離；不適用可能繞過保護 | high | 採納 | A-R4、A-R13、§3.2 第 1 項 |
| F9 升級缺 drain 條件與 promotion 邊界；PID 1 描述錯誤 | high | 採納 | A-R7、A-R11、A-R12、§2.3 |
| F10 marker 可在動態調度、必修缺陷、回歸未過時寫入 | high | **部分採納**：必修缺陷、直接部署、consumer、回歸列入 marker 條件；動態調度維持為出關條件 | §7.2、§11 第 1 項 |
| F11 不漏不重沒有處理 cursor 過期與新 DB | high | 採納 | §5.3、WP-C5 |
| F12 host 唯讀入口沒有權限邊界 | medium | 採納 | WP-C1e、X8 |
| F13 策略切換與授權到期對已預留工作的處理 | medium | 採納 | §4.2、§2.4 |
| F14 重試用完改模型沒有界定種類 | medium | 採納 | D5、§1.3、§11 第 6 項 |
| F15 額度有效期的現況描述錯誤 | medium | 採納 | §2.4、D3 |
| F16 D3、D6 的驗收過弱 | medium | 採納 | D3、D6 |
| F17 沒有 branch 清理契約 | medium | 採納 | §6.3、X3 |
| F18 M4 的 W-1 沒有承接或處置 | medium | 採納（列為待 owner 裁決） | §0.3 第 10 項、§11 第 2 項 |
| F19 工作包過大、缺接線驗收 | medium | 採納 | §10.1、WP-A-INT、WP-B-INT |
| F20 git 自動 gc 已有修正 | medium | 採納 | §2.5、§8 |
| F21 選模現況被簡化 | medium | 採納 | §2.4、§4.1 第 8 項、§4.2 |

### 13.2 第 2 輪（r2；high 1、medium 2）

第 1 輪的 21 項中 20 項判定到位，F15 未到位；另有兩項新發現。

| 發現 | 嚴重度 | 處置 | 落點 |
|---|---|---|---|
| F15 D3 會讓尚未重置的低額度訂閱提前恢復可用 | medium | 採納 | §2.4、D3 |
| N1 正式環境驗證被列為正式環境安裝的前置，形成循環 | high | 採納：§8 各項分成交接前與安裝後驗證 | §6.2、§7.1、§7.2、§8 |
| N2 A-R12 把 release 的防寫邊界擴大成不可讀 | medium | 採納 | A-R12、§3.4 |

### 13.3 第 3 輪（r3；high 0、medium 1）

第 2 輪的三項都判定到位；一項新發現。

| 發現 | 嚴重度 | 處置 | 落點 |
|---|---|---|---|
| N3 D3 的 10% 門檻沒有限定在週額度，會擴大到 5 小時視窗 | medium | 採納：門檻限定為週額度，5 小時視窗維持以耗盡判定 | D3 |

### 13.4 第 4 輪（r4；high 0、medium 0、low 0）

N3 判定到位；差異沒有帶進新的問題。判定：通過。

| 輪次 | 版本 | high | medium | 結果 |
|---|---|---|---|---|
| 1 | r1 | 10 | 11 | 需修正 |
| 2 | r2 | 1 | 2 | 需修正 |
| 3 | r3 | 0 | 1 | 需修正 |
| 4 | r4 | 0 | 0 | 通過 |

審查者：codex `gpt-6-astra`（唯讀）。各輪的指示、發現全文與規格快照保存在編排目錄，不進 repo。

### 13.5 定稿前自查（r4 → r5）

對抗審查依指示把主機盤點當作已查證的事實，也沒有看編排目錄的待辦清單，所以有兩處它看不到。自查後補上：

| 項目 | 修正 | 落點 |
|---|---|---|
| cortex 的其他使用者沒有盤點：候選清單裡有與其他程式共用的目錄，以及判斷服務金鑰的來源 | 補查並列出已知的使用者；允許清單逐項要有歸屬與使用者的證據；金鑰來源先搬走 | §2.1、§6.1、WP-D1、X3 |
| 待辦分流不完整：約十六張 open issue 與數項待辦沒有歸類，其中幾項其實擋到出關 | 對全部 open issue 與待辦逐項分流；#34、#43、#44、#67、#70 併入工作線 A 與必修缺陷 | §9、§3.5、§8、WP-B0 |
| serialwrap 一項是經其他 session 轉達，且改動了 owner 先前的裁決 | 不列為既定裁決，改列待 owner 確認 | §0.2、§1.3、§11 第 9 項 |

### 13.6 第 5 輪（r5；high 1、medium 2）

審的是 13.5 補上的內容。

| 發現 | 嚴重度 | 處置 | 落點 |
|---|---|---|---|
| N4 #11 被放到交接後，但升級的 migration 路徑會刪掉備份目錄裡不是備份的檔案 | high | 採納：移入工作線 A，升級驗收加入對應案例 | WP-A5、§3.4、§9 |
| N5 待辦中有三個子要求沒有去向：同級模型輪替、並行格數隨額度調整、修訂 spec 的命令分類 | medium | 採納：前兩項納入 D4、D2；第三項明列在交接後佇列 | D2、D4、§9 |
| N6 X3 的「由 owner 接受」沒有界定能否代替遷移 | medium | 採納：只允許遷移或核准退役使用入口，兩者都要有不再依賴的證據 | X3、§6.1 |

### 13.7 第 6 輪（r6；high 0、medium 0、low 0）與總表

N4、N5、N6 都判定到位；差異沒有帶進新的問題。判定：通過。六輪上限用完，審查結束。

| 輪次 | 版本 | 審查範圍 | high | medium | 結果 |
|---|---|---|---|---|---|
| 1 | r1 | 整份 | 10 | 11 | 需修正 |
| 2 | r2 | 核對 21 項＋改寫後的全文 | 1 | 2 | 需修正 |
| 3 | r3 | 增量 | 0 | 1 | 需修正 |
| 4 | r4 | 增量 | 0 | 0 | 通過 |
| 5 | r5 | 自查補充（13.5），附 open issue 與待辦清單 | 1 | 2 | 需修正 |
| 6 | r6 | 增量 | 0 | 0 | 通過 |

審查通過的是規格本身；不代表任何實作或實機驗收已完成。

### 13.8 工作線 G 的對抗審查與重寫（r7～r12）

owner 12-05 指示把成果整合與 CI 的題目加入規格並重新對抗審查。審查者同前（gpt-6-astra），另計輪次；原定上限六輪，owner 看過第 G6 輪後指示再跑三輪（G7～G9），把 medium 也清掉。提示、發現全文與各版快照在編排目錄 `m6/spec-review/roundG*`。

| 輪次 | 版本 | high | medium | 說明 |
|---|---|---|---|---|
| G1 | r7 | 1 | 6 | 交接流程的順序死結；同步、直接提交、暫代腳本、資源競爭、失敗項分類、出關順序 |
| G2 | r8 | 2 | 2 | 兩個 high 都是 r8 為了回應 G1 新加的規則造成的循環 |
| G3 | r9 | 0 | 2 | 都在「暫停派工」的操作細節 |
| G4 | r10 | 0 | 1 | 同一項：暫停派工與 Thala 派工之間的時序 |
| G5 | r11 | 0 | 1 | 同一項，第四次 |
| G6 | r12 | 0 | 2 | 重寫後的版本。兩項都以審查者建議的改法在 r13 修正：本機驗證不列舉補跑清單，改為引用 workflow 的步驟；檢查點補上 windows 的 label。並依建議再刪三處重複的文字 |
| G7 | r13 | 0 | 1 | G6 的兩項與三處刪減都到位。新的一項：把各次執行的起迄時間合計寫成 CI 用量，會誤導成本判斷。r14 刪掉這個數字，只留次數並引用資料檔 |
| G8 | r14 | 0 | 0 | 通過；r6 到 r14 的完整差異沒有仍成立的 high 或 medium |
| G9 | r14 | 0 | 1 | 不沿用前幾輪的結論，從接手的操作者與 owner 的角度重走一遍。新的一項：G-R3 引用 CI 的 root-mode 步驟，但那一步會在主機建立帳號、改權限、安裝探針，不能直接在正式主機執行。r15 在 G-R3 補一句：在拋棄式容器內執行、不套用到正式主機。owner 指定的三輪用完，r15 的這一句沒有再送審 |

**為什麼重寫。** 每一輪的修正都是再加一層程序，r11 的這一節長到十條規則、四條工作線，連續四輪卡在同一類時序問題。owner 12-05 問「有考慮過 DRY KISS YAGNI 嗎」。回頭看有三個錯：repo 已經有 `scripts/gates.sh` 與 preflight，卻另外規定一個新的驗證入口，事實資料也在規格與資料檔各寫一份；時序問題來自兩個自找的複雜度——整合分支與受管分支各走各的、在 Thala 忙的時候跑很重的本機驗證——卻一直補洞而不拿掉來源；把只是也許用得到的東西（驗證入口的產品化、image 建置重試、多張量測程序、CI 觸發預算表、暫停派工的授權）寫進了出關範圍。r12 拿掉來源（G-R2、G-R3）、沿用既有工具，其餘不做；其中還值得記著的兩項在 §9.5。

**先前的發現在 r12 的去處。**

| 發現 | r12 |
|---|---|
| G1 #84 的安裝後驗證排在第一張 claim 之前 | §8 的 #84 列：安裝後只核對 gate 定義與逾時設定 |
| G2 同步時不保證可快進；G3 直接提交可能削弱驗收 | G-R2：主 agent 不改程式，例外只有 owner 核准的變更，核准後在沒有未結案 claim 時快進一次 |
| G4 暫代腳本不完整；G8、G10 覆蓋清單的循環與去重 | G-R3：沿用既有工具並存檔；要跑的內容直接引用 workflow 的步驟，只省略同組態且已有 gate 證據的 |
| G5、G11 本機驗證與 Thala 互相干擾；暫停派工的時序與擁有權 | G-R3：只補 gate 沒做的，在 Thala 閒置時執行、期間不送件；不使用暫停派工 |
| G6 失敗項的調查與分類 | §11 第 12 項由 owner 決定；要修就是既有 issue 的一般 claim。X13 維持「原因不明的不算已處置」 |
| G7 出關順序漏掉合併後 `main` 的結果 | §8A.4 |
| G9 #84 的核准與實測互相等待 | §11 第 13 項：先核准並放寬逾時，第一張跑完再定值 |

**接受的風險。** r12 沒有為這些情況訂程序，發生時回報 owner 處理：revision 3 的第一張 claim 仍然逾時；本機驗證執行期間 Thala 因既有 claim 啟動了 job；出關 PR 才第一次遇到只有 CI 會跑的失敗（owner 可用 §11 第 11 項的檢查點降低這一項）。
