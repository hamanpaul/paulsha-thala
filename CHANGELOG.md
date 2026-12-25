# Changelog

本專案所有重大變更都會記錄在此檔案。

格式基於 [Keep a Changelog 1.1.0](https://keepachangelog.com/zh-TW/1.1.0/)，本專案遵循 hamanpaul project policy v1.0.17。

## [Unreleased]

- **M6 出關：Thala 取代 cortex 成為正式環境。** 完整條件與證據見 `docs/m6-spec.md` 與出關 PR；細項見 `changelog.d/`。
  - 直接部署：不用容器與 root，以使用者層 systemd 執行；`thala-ctl` 提供安裝、升級、退回、備份與重啟，容器部署保留。支援同 UID 模式，doctor 標示 owner 已接受的隔離差異；image 支援 arm64。
  - 交接：installer 以十七步流程停用並移除 cortex、從零安裝 Thala 並寫入 handoff marker；破壞性步驟只依事先簽核的清單執行，可中止與續跑。
  - 對外唯讀查詢：monitor 新增 consumer 入口，提供工作狀態、受阻原因、結案、額度與資料表查詢；寫入一律拒絕。
  - 動態調度：版本化的調度策略（守門線、並行格數、到期優先、輪替）可在執行期切換；額度用盡、模型不可用或訂閱滿格時改派，語意失敗不換模型；同訂閱共用額度觀測；新增每日彙整、模型表現、額度與切換歷史查詢；可給暫時授權並於到期自動還原。驗收對照見 `docs/m6-scheduling-acceptance.md`。
  - 合併前檢查：ship gate 納入 test-support 測試，並拆成 integration 與 integration-slow 並行執行。
- `CLAUDE.md` 加入設計原則 DRY、KISS、YAGNI（owner 12-05）：先沿用既有的工具與規則、先拿掉問題的來源再考慮加機制、只做目前範圍需要的。
- M6 實作規格 r16 定稿（`docs/m6-spec.md`）：工作線 G（出關才開 PR）與 owner 12-05 對十三項待裁決事項的裁決。
- dogfood 第二、三批（Thala 在 v0.0.1 正式環境並行完成）：新增 `thala decision-queue`、`thala next-step` 唯讀 CLI；monitor 的下一步 view 新增結構化的受阻原因與等待條件（協定版本 2→3）；ship gate 執行 test-support 測試；修正 Core reconcile 的 Ready 競態、agy 額度用盡的辨識與改派、Done 結案後的終局 view；CI 主機 root-mode 步驟排除容器契約測試；plan 規模過大且不能拆子 claim 時先詢問主 agent；修正外連擷取 stop 路徑的偶發誤判。
- 功能版架構文件 `docs/architecture/`（總覽＋11 個功能頁）、重建工具 `tools/architecture_*.py`、文件測試 `tests/test_architecture_docs.py`；CI 新增 `python` job 執行 pytest。
- CI 省分鐘（owner 12-04）：feature 分支只由 pull_request 觸發；Windows 只在 main 或 `ci:windows` label 時執行；test-support 失敗後不再跑 release 建置、mingw 下載與 Windows 交叉檢查。preflight 新增 test-support 測試。
- dogfood 第一批後續（Thala 自行完成並合併）：planner 的 plan 格式錯誤在收取時判為輸出無效並重試，重試用盡時標明原因；CI 的 root-mode 步驟安裝同次建置的隔離探針到產品路徑（#85，v0.0.1 正式環境的第一張 claim，agy 擔任 builder）。

## [0.0.1] - 2026-12-04

第一次發版（owner 2026-12-04 裁決）：M5 出關的 RC 加上 dogfood 第一批。功能符合重構計畫 §17B 的 Bootstrap MVP 定義；dogfood 的人工介入率尚未達到 P5 的量化門檻，因此版號放在 0.1 之前。

- dogfood 第一批（Thala 在容器內自行完成並合併：issue #73～#77、#79、#81，以及 #80 的第一部分）：production image 的 agent CLI 不再鎖版（建置時取最新版、記錄實際版本與真正 agy 執行檔的 sha256，容器內不更新，CI 維持固定版本）；Thala 執行 git 時關閉自動 gc 與自動維護；啟用 agy 派工（neon、hydrogen，stream-json、只授予單一登入檔）；修正 `thala health` 啟動三個 forge 週期後恆為「刷新逾期」；planner 漏填 daemon 自有欄位時依啟動骨架補上（`gate_pins` 只差順序視為一致），不再永久受阻；CI linux 工作在 test-support 失敗後仍執行後續步驟；`s16_tier_trace` 測試失敗時印出 job 結束原因與 stderr 末段。
- M5 出關後續：CI 的 linux 工作釘在 ubuntu-24.04（與產品映像檔同版；ubuntu-latest 已是 26.04，其 curl 8.18.0 在 proxy CONNECT 被中止時不回報本機位址，F-JPX2 必然失敗）；`docs/m5-exit-report.md` 記錄 2026-12-03 併入 `main`、合併時的 CI 狀態與 owner 裁決，並補上交給 M6 的項目。
- 修正啟動時的共用 object 檢查：略過 git 進行中的鎖檔（Core 擁有、檔名以 `.lock` 結尾、權限不超出 0644 的一般檔案，例如自動維護的 `objects/maintenance.lock`），其餘不合規的節點照舊拒絕。原本 daemon 若在 Core 執行 git 時重啟，有很低的機率因這個鎖檔而啟動失敗一次；在 git 2.47 以上（自動維護改為背景執行）較容易發生。
- 測試：`r105_f8_commit_under_shared_repository_0640_passes_startup_layout` 的 git 呼叫關閉自動維護與自動 gc。git 2.47 起自動維護在背景執行，commit 返回後鎖檔還會存在一小段時間，測試走訪 objects 的輔助函式會撞到（以 git 2.56.1 實測 30 次失敗 2 次，修正後 60 次全過）。
- CI：fault-gate 回歸夾具啟動替身行程後先等 argv[0] 就緒（`/proc/<pid>/cmdline` 在 exec 完成前短暫為空，身分檢查會間歇誤判，`m5_fault_gate_regressions_pass` 因此偶發失敗）；linux 工作加上清理 runner 磁碟的步驟（test-support 建置時連結器 SIGBUS）；出關報告 E3 補上根因更正。
- CI 第四輪（linux test-support 與 root-mode 步驟，皆為測試夾具與 workflow，產品程式不變）：JEV 契約測試的假 curl 先讀完 stdin 再輸出（原本不讀就結束，`JevJudgmentPort` 寫金鑰標頭時偶發 EPIPE，呼叫被記成 TransportError，CPU 少的 runner 才常見）；F-JPX2 第三輪診斷的失敗訊息補上事件寫入時間、呼叫與 proxy 事件紀錄；`cred_grant` 測試夾具先建立空的 state database（store 不讓 root 建立不存在的 DB，F-COP6 root-mode 測試因此必定失敗）；root-mode 步驟的 `uid_daemon` 排除只能在 WP14 容器 fixture 執行的 `m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds`。
- CI container：WP4a-1 F-IMG7 在主機執行 `thala-ctl preflight` 時補上拋棄式 `THALA_HOST_ROOT`（M5 起 preflight 是記入 ops 的 host 命令，ops hook 缺 host root 回 exit 4）；「Docker TCP 可連時拒絕並回 exit 3」的斷言不變，產品不變。
- M5 CI 第二輪：image 驗收依 helper 無 build-info／marker 的協定檢查標記缺席；benign stderr fixture 避開 1 秒期限並等待完整狀態；Windows 明列 Linux 效能、UID proxy 與 bash collector 的測試限制；live Core 投影比對改在同一 SQLite snapshot 載入 runtime slot／quota／exit 事實，保留原斷言。

- M5 Windows CI：worktree／harvest／Cargo vendor 測試沿用既有路徑正規化，簽註報表 fixture 在 Windows 保留 git 搜尋路徑；Linux Docker mountinfo 與 POSIX 腳本測試標示平台需求，Linux 斷言與執行條件不變。

- CI：linux／windows checkout 改抓完整歷史（F-CHD12 固定基準 commit）、linux 補 /usr/bin/node 供 SP2 複核、container 工作逾時 45→90 分、policy 引擎 ref 對齊 v1.0.19（原釘 1.0.17 致 configuration error）。
- M5 出關報告定稿（`docs/m5-exit-report.md`）：最終 RC 5481002c、凍結 69f849ed，T1 v8 八張 cohort（merged 7、withdrawn 1）、X1～X8 對照表、owner 例外接受 E1～E5（X7 成本 2.907× 等）、揭露 L1～L10 與交給 M6 的事項；owner 2026-12-02 簽核 M5 出關 PASS。
- M5 R105-F11 F10 binary 遇到 F10 之前的舊格式生效凍結（沒有內嵌量測輸入）時，launch gate 關閉、不判定試跑暫停、限流期限仍依舊凍結的包絡門檻計算，不再讓 Core tick 與 daemon 迴圈整體失敗；v7 生效中 upgrade-image 的 rc-subset 因此可以通過（維持 R101-F2 的切換順序）。
- M5 R105-F10 夾具補齊合法量測輸入、tier 與授權凍結綁定，保留歷史授權／負例語意；修正 Linux／Windows 測試 clippy；撤回範圍外的 sync-creds pi 金鑰形狀檢查（M4 測試維持原樣，符合 F-CHD12）；s11_12 copilot wrapper 測試改由子程序寫入執行檔，消除多執行緒 fork 造成的 ETXTBSY 偶發。
- M5 R105-F10 docker 測試的量測名單與 daemon 設定同源：fault-gate 夾具（route_version=no_copilot）的量測名單移除誤加的 copilot；注入與 fault gate 測試容器的 capability_tiers 只保留夾具名單內的模型；fake 凍結產生器改讀測試容器實際載入的 daemon.json。
- M5 R105-F10 docker 注入測試配合凍結規則：注入 driver 依 fixture 包絡補回 pi profile 共享預算與 Vertex 假環境（缺額會在派工交易回 BudgetExhausted 而被靜默略過）；F-INJ-12 改為先以正式命令安裝測試凍結，再提交綁定該凍結、對應第一個登記 issue 的 cohort claim，並以 tier 同源的 daemon.json 開機。

- M5 R105-F10：量測角色、tier 與必要路由改由完整凍結輸入提供，授權修訂／launch／J13／J14／報表共用資料；支援 pi Anthropic Haiku／Sonnet 首次換模，保留歷史 digest 與 J23 相容熱升級，明訂舊 JEV worker 更新前提。

- M5 v8 共用物件權限修正（R105-F8）：Core 寫入物件後重啟時，daemon 啟動檢查把 Core 擁有、權限為契約子集的節點收斂回 0755／0444，不再拒絕啟動；寫入位元與 owner 不符仍拒絕。
- M5 v8 包絡寫鎖競爭修正：包絡觀測遇到 database is locked 時不關閘；凍結期間 launch 授權要求最近一次用量觀測不超過 600 秒，過期暫停 launch、恢復後自動繼續。

- M5 v8 隔離探針與租約掃描修正：讀 /proc 時，掃描途中結束而回 ESRCH 的程序視為已結束（不再誤記 probe_error 隔離事故或 lease_unsafe）；peer 路徑的 root stat 只有確定不存在才排除，其他錯誤 fail-closed。

- M5 v8 平行啟動修正：candidate commit 掃描略過缺物件的 ref 並涵蓋每個 worktree 的 HEAD；candidate ref 尚未建立時 launcher 只等待、不累計三次上限；launch gate 關閉時不準備 worktree。

- M5 v8 補充修正：GC 讀回結束時還原共用物件權限，`upgrade-image`／`rollback-image` 在停止容器前先正規化（否則 GC 之後 daemon 無法再啟動）；pair-run 的本機 source 覆寫接受路徑含 `@` 的既存目錄（Thala job 的暫存目錄即含 `@`，原本讓 unit gate 在 RC 基線上必然失敗）。

- M5 正式 T1 v7 之後的修正（v8，規格「R105 正式 T1 v7 之後的修正」）：外連擷取只收目標容器的 conntrack 事件並忽略 tshark extcap 警告；外連取樣改由獨立執行緒每 2 秒執行；`m5 finalize` 以 tar 串流進出容器並帶 bypass 稽核；已結案 claim 離開 merge queue；ship candidate 衝突修補取得衝突內容並以 target 為比較基準；沒有 active 試跑凍結時 image 升級與回滾略過 rc-subset；X7 重工方向改為越少越好。

- cohort gate 測試不再受主機 CPU 負載影響（#21）；integration 修補產生的候選可接續（R103-F3）；pair-run 由 host 端備妥私有 repo（R103-F5），一次性容器補齊帳號與三個 Cargo profile 值，builder 前將 base integration.json 驗證為記憶體 argv，移除 gate.sh；builder 以 setsid／wait 啟動並清除該 process group，後續 git 禁用 hooks，gate 使用新建的獨立 Cargo home／target 與正式 wrapper 相同的 vendor config，直接執行同一 integration gate（timeout 7200 秒、out/gate.log）；仍同 uid／同容器，git config filter 等為已知限制，不宣稱完全防篡改（R104-PE）；worktree 回收先輕量篩選、`slowest_claim_ms` 改為實際值（R103-TICK）。

- JEV 判斷回覆在 proxy 事件寫入前完成時不再被誤判為格式錯誤（R103-JEV）。

- 派工拒絕訊息寫明訂閱週額度低於保留門檻或並行 slot 已滿的實際數值（R102-F21）；git 歷史查詢逐筆容錯、診斷節流（R102-F20b）。

- git 歷史查詢失敗改為等下一個 tick 重試並寫入 daemon stderr，不再渲染成 NoLegalPath 或向主 agent 提問（R102-F20）；探針分批補上 self_dirs 單獨成批的邊界（R102-F19b）。

- 隔離探針輸入超過單框上限時由 daemon 分批執行並彙整（不截斷、不抽樣），修正並行時 before_agent 誤記 probe_error 隔離事故；完整清單另設 1 MiB fail-closed 上限（R102-F19）。

- 凍結期間的 hot upgrade／image 回滾延續外連擷取證據：升級與回滾在排空中串接 capture session，定稿以 DB 排空證明接受多段 session；`m5 finalize` 補帶 `--host-egress`（R101-F15）。

- R101 獨立審查修正：python gate 不再外洩 HOME（E2）；耗盡類 ResolveBlocked 的已排入回答判為不適用、不寫 decision（C2）；deadline 暫存檔改用 0700 私人目錄（D2）。

- pair-run 讀取凍結狀態改為逐欄 key=value 解析，接受行尾 `rc_subset_fixtures=`；修正 active 凍結下 pair-run 必定失敗（R101-F14）。

- builder prompt 加入 `## Gate self-check`：列出 claim 釘住 gate 的 `how_to_execute`，交付前自我檢查，無關失敗不得擴大範圍（R101-F12）。

- 驗證：`scripts/gates.sh` 新增 `python` gate，接上 P13 與 docker/tests 未被 gate 執行的 python regression，並修正 fix-B2H 後失效的一則（R101-F10）。

- R101 完整凍結彩排修正包：release promotion Healthy 只解除自己的 Drain（F3，fail-open）；無 gate 時被拒的 resume 不寫 gate、覆核失敗 detail 寫明原因並計入 fail_closed_count（F5）；builder 重試 prompt 帶前次 branch_mutation 失敗與 revert 提示（F8）；RetryExhausted／AdversarialReviewExhausted 不再提出回答無效的 ResolveBlocked（F9）；watch deadline 不再 export 全部函式（F4）。

- 文件：P13 證據相容 runbook 的 refresh 分類說明補上 `exec refresh --forge` 不計入列（R101-F6）。

- 文件：規格 §5.7、§7.4 與 P13 證據相容 runbook 改寫為 G5／G6 交付後的現況（R101-F7）。

- P13 增量審查修正：rc-subset 在 ci-release runtime 保留呼叫端提供的 `THALA_M5_PROD_IMAGE`，交由 driver 核對 prod flavor 與 source tree。

- P13 fix-B2H／fix-B2M：停機回滾無持久維護 Drain 證明即拒絕；runtime prod 與 CI images 分開核對，驗證失敗保留 Drain。

- 修復 P13 完整 gates 回歸：capture／RC 收據接線、image fixture 契約、凍結視窗、快照一致性及 Windows 測試 cfg。

- 修正 P13 獨立審查：既有 operator gate 持久保存包絡待覆核意圖；強殺／無排空證明的 capture 永久失效，停止覆蓋不延伸至封存時刻。

- P13 第二批：獨立 reviewer 與私有 raw、無損 image 回滾、rc-subset 開派閘門、唯一配對及可重試 manifest 定稿。

### Fixed
- M5 定稿 wrapper 改以 tar 串流進出容器 tmpfs（`docker cp` 無法存取 tmpfs）。

- P13 G0～G4：整合修正凍結期包絡、並行視窗、恢復與 host 擷取路徑；control evidence v2 保留 v1 歷史讀取。

- M5 出關整合修正包 P12（agent job 的 cargo 環境、builder target 回收；owner R96、issue #32 第一項）：Container 部署的 agent job 與沒有 runner 的 shell gate 套用 CargoTest gate 同一組 cargo 設定（`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`），擴充 m4 §8.3 環境白名單，Local／Windows 不變；builder 的 UID 租約釋放前，root daemon 把 worktree 內帶 cargo `CACHEDIR.TAG` 簽章的 `target/` 搬到 root 管理的待清理區 `/claim/build-cache-reclaim` 再刪除，不跟隨 symlink，每輪 tick 先 sweep 殘留；使用前驗證待清理區每一層上層都只有 root 能改動，只差 mode 時就地修正；失敗只記 doctor、不擋租約，紀錄經 tick 回傳值由 daemon 發布。降低 11-20 試跑中 builder target 在 10 分鐘內長到 52G 的峰值與並行累積量，但不是硬上限（#22）。無 schema／migration、enum 變體或 pub 型別變更，M1～M4 測試期望不變（規格 §4.15a P12、§13.5 第 86 列）。

- M5 出關整合修正包 P11（衛生 gate；owner R87）：新增 ship-required 的 worktree-exec gate `hygiene`，依序檢查 `cargo fmt --check`、test-support 的 `--no-run` 編譯與 clippy `-D warnings`，失敗摘要成為 gate findings；補上 unit／integration gate 抓不到的 claim 間污染（R75 #09、R76 #08）。每張範本須新增 hygiene 的 machine_gate AC（規格 §4.15a P11、§13.5 第 85 列）。

- M5 出關整合修正包 P10a（docker 探針邊界；sol 第三輪審查）：不送 SYN 時探針埠照樣握到豁免時窗結束；探針寫樣本有界（300 ms）、不長時間持有維護共享鎖，失敗時 doctor 可見；bind 資源故障不再當成不可達；evidence-draft 與 finalize 的歷史阻擋與揭露一致（規格 §4.15a P10a、§13.5 第 83 列）。

- M5 出關整合修正包 P10b（sol 審查 E、F）：沒有對應 integration AC 的 ship-required integration gate 失敗時，與有 AC 時一致——builder 在跑先等、收取無變更重跑同一個 ship 的 gate、仍 Fail 才回 builder；等待的 job 停滯（逾時＋kill 寬限＋900 秒仍未收取）且重試已達上限時，照原本的 `RetryExhausted` 阻塞，不再永遠等待，也不派 successor；停滯出口的重試上限與 domain 同樣取最新生效授權，授權收緊後照樣生效。無 schema／migration、新 enum 變體、facts 欄位、`.thala/gates` 或 protocol／wire 變更（規格 §4.15a P10b、§13.5 第 84 列）。

- M5 出關整合修正包 P9（integration gate 重跑沒有觸發；R75 彩排 #08）：integration gate 偶發 Fail 之後，builder 的 process tree 一結束、harvest 還沒收取，Core 就派出下一個 builder attempt（integration Fail 分支的 builder 沒有 `AlreadyRunning`），R61 的 gate 重跑條件永遠不成立而耗盡重試；改為先等仍在跑的 builder 收取，無變更即重跑同一個 ship 的 integration gate，與 unit gate 的 P1 行為一致，重試上限不變。無 schema／migration、新 enum 變體、`.thala/gates` 或 protocol／wire 變更，M1～M4 測試期望不變（規格 §4.15a P9、§13.5 第 82 列）。

- M5 出關整合修正包 P8b（skip_cap 凍結範圍、R63 repo 範圍、R62 回收時機）：重新凍結後，作廢凍結的 skip 不再佔新凍結的 `skip_cap`（歷史事件照列在作廢 cohort 之下）；(j)(q) 只認凍結 target repo 的認證並行視窗，(q) 另要求視窗含試跑 job 的根 claim；candidate ref 等產出它的 worktree 持久標記刪除後才回收，不再讓 worktree 永久卡在 `OutputNotPreserved`。另記三條裁決不修的已知限制（exit-gate 看不到卡住的 worktree、R85、R86）。無 schema／migration、DecisionKind／InterventionKind／CHECK enum、`.thala/gates` 或 protocol／wire 變更，M1～M4 測試期望不變。

- M5 出關整合修正包 P8a（外連判定；owner R83／R84）：docker 探針豁免改為需要探針自己寫入、早於封包的樣本作正面證據（TCP 對本地 `IP:port`、遠端與時間，DNS 對時窗；sol 審查 F1）；模型外連只記錄、揭露，不再擋定稿鎖 (t)、`doctor --strict` 與 codex RC 驗收，只擋 docker API 等 host 保護違規、JEV 代理繞過與證據缺漏；evidence-draft、`trial egress-verdict`（退出碼不變）與定稿報表分開列揭露與阻擋。無 schema／migration 或 protocol／wire 變更（規格 §4.15a P8a、§13.5 第 80 列）。

- M5 出關整合修正包 P7（修復意見綁定；R73 彩排實測）：builder 無變更（`CandidateNotRetained`）之後，下一次 builder prompt 仍帶 candidate 上目前仍有效的 gate／review 失敗意見，不再整段消失；已被同一 gate／reviewer 較新 Pass 蓋過的舊 Fail 不帶入，與 next_step 共用同一套覆蓋規則。無 schema／migration、DecisionKind／InterventionKind／CHECK enum、`.thala/gates` 或 protocol／wire 變更，M1～M4 測試期望不變。

- T0 blocker 反例 j 的期望隨 R63 加入 (q)，與 (q) 改以認證並行視窗判定的語意一致。

- 新增 `docs/m5-exit-report.md` 草稿，先收錄 T1 試跑問題回顧（七類問題、四項根因、流程改變）。

- M5 出關整合修正包 P6（外連判定；owner R64／R65／R66）：image 內建 claude managed settings（`CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`）關閉 claude CLI 遙測；docker 探針依事件特徵歸 daemon（F1）；代理自身的 DNS 依時間、未送 ClientHello 的上游連線依位址歸代理，gate 一併排除（F4）；名稱關聯加回溯上限（F5）；job 自身樣本優先於 root 已關閉連線樣本、服務 UID 事件改由容器層判定（F3b）；無主事件對照各 harness 白名單聯集（R64）；容器層 daemon 白名單併入 harness 白名單（R65）；正式入口在凍結期間的容器時窗與 job 範圍對齊 finalize（F9）；三個呼叫點共用主機集合。copilot 遙測主機（R66）由 host 設定加入。離線重放 v4：剩餘違規只來自 datadog、容器 Clean、bypass 0。無 schema／migration、enum、gate 定義或 protocol／wire 變更，M1～M4 測試不變。

- 依 owner R67，generate_select 的 candidate 選擇回答比照最終核准，營運稽核自動判為不計入，不再每筆留下未分類動作。

- M5 出關整合修正包 P1（Core 迴圈）：gate 失敗後 builder 回報無變更時改派 gate 重跑（owner R61、issue #38；首次失敗仍先回 builder，每次無變更仍計一次 build 重試）；`ApproveSpecChange` 可用 Disposition 回答並寫成既有 FindingDispositionOverride（issue #41）；planner 寫入授權外的 closing op 時在收取階段判 OutputInvalid（B-11）；Container builder prompt 限定 repack／gc 只能在最後一個 commit 之後（issue #43）。無 schema／migration、enum、`.thala/gates` 或 protocol／wire 變更，M1～M4 測試期望不變。

- M5 出關整合修正包 P2a（報表與量測；owner R60／R63）：Unobservable job 經 `jobs.reservation_id` 取預留上限計價（A-01）；簽收一致性稽核限縮在生效凍結稽核窗並揭露窗外筆數（A-02）；`exec decide` 最終核准以 claim＋時間唯一後備對應判為不計入（A-03）；定稿鎖 (q) 放寬為認證並行視窗內逐路由與不同 UID job 重疊（C-02）。規格 §6.4、§7.2、F-ISO8、§4.15a、§13.5 同步回寫；無 schema／migration、新 enum 或 gate 定義變更。

- 修正測試與彩排污染正式 ops 稽核（出關審查 A-02）：ops hook 簽收前核對目標容器 `/etc/thala` 掛載的 host root 等於目前 `THALA_HOST_ROOT`，不符或 inspect 失敗改記 `ops.pending` 延後；找出元凶測試（`wp14d_scripts::c9_j11_replace_has_one_truthful_conclusion_for_each_action`、`wp14d_r9_scripts::s17c_9_fallback_synthesizes_verdict_and_indents_stdout_and_stderr`）並改用假 docker 與不存在的 `THALA_CONTAINER`；放寬 s12a 等 M5 測試的 git 逾時（10 秒改 60 秒，B-02）。無 schema／migration／enum 或 gate 定義變更；host script 不進 image。

- 接上 X7 對照組 `thala-ctl m5 pair-run` 分派（原本印「尚未實作」並退出 2），並修正樣本：claude 樣本的 token 與 requests 依定稿 `parse_claude_stream_json` 的同一規則自 raw 填入（解析不到才記 `unobservable`），避免定稿誤判 `control usage mismatch`；`first_review_passed` 與 `reviewer` 改由 `--first-review-passed`、`--reviewer` 明確提供、缺漏即拒絕寫入；`size_bucket` 依 `m5-size-1` 產生；claude 憑證優先使用長期 token（環境變數或 `claude/long-lived-token`，以 `-e NAME` 交給一次性容器），不再預設複製 OAuth 登入檔。無 schema／migration、新 enum 或 gate 定義變更，不動 daemon-protocol／monitor-wire；新增先紅後綠 regression（含樣本與定稿解析一致性測試）。

- 修正 JEV judgment provider 的請求缺少 `Content-Type: application/json`：curl 的 `--data-binary` 預設送 form 編碼，JEV API 一律回 422，正式環境 shadow 判斷全部 unavailable（出關審查 C-05）。

- 修正已結案 claim 的 candidate ref 沒有任何回收路徑，過了 retain_until 後被 `doctor --exit-gate` 判為 unaccounted 而卡住出關（出關審查 C-01，正式環境 `candidate_refs_unaccounted=5`）：依 owner R62，Core 每個 tick 在 worktree 清理之前新增一步，對「已結案、已到期、candidate_ref_recyclable 回 Ok」的 ref 以既有 RecycleCandidateRef 回收並登記 recycled_by，不需逐 claim 授權。流程是先記意圖、以建立時 commit 做 CAS 刪除、依觀測定結果；中斷後重啟可從三個中間狀態接續且不重複；被 evidence 引用與未結案的 ref 不回收；單一 ref 失敗不擋其他 claim，ref 被改指屬永久失敗、不刪除也不每個 tick 重試。無 schema／migration、新 enum 或 gate 定義變更；新增先紅後綠 regression。

- 修正 integration gate 失敗後 repair 重做出與既有 candidate 相同 (claim, tree, base) 時，harvest 因 candidates UNIQUE 每個 tick 失敗、job 永遠停在 launched 並佔用併發名額（issue #40）：改沿用既有 candidate，不寫重複列也不建新 ref，記 CandidateNotRetained（與 builder 沒有新 commit 同語意），job 正常收為 terminal、釋放名額並計一次重試，用完走既有 RetryExhausted。無 schema／migration、新 enum 或 gate 定義變更；依 owner R58 新增先紅後綠 regression。

- 依 owner R54，Copilot job 的內建 task／explore／general-purpose／code-review 使用 session model inheritance，避免 task 預設 Haiku 造成 C5 拒收；wrapper 每次重建 job 專屬設定。Core 仍核對主工作及子工作每則回答，異模或缺模型仍拒收，無 schema／migration 或 gate 定義變更。

- 修正 gate 超過 64 KiB 長行的丟棄區略過 PEM 辨識而洩漏後續 key body：以有界串流狀態處理跨 buffer／保留上限的 BEGIN 與 END，缺尾持續遮蔽；新增合成資料的 findings／修復 prompt regression，確認 token 截斷無可用片段。同步追認 eff3120 的 Container Builder 私有 object context HEAD tree 量測；無 schema／migration／enum 或 gate 定義變更。

- 修正 UID container 修復 builder 的新 HEAD 僅在 attempt 私有 objects 時，build-location 量測遺漏該 object context，導致 completed 結果因 BuildId 缺失只列 history。HEAD tree 使用既有 object-context 驗證與有界 isolated Git，gate／reviewer／Local 路徑不變；補私有 commit 與 symlink 拒絕 regression，無 schema／migration 或 gate 定義變更。

- 修正 selector／comparison 的 candidate ID／BuildId seed 被誤當檔案路徑而固定判 InputMutation：僅對本 claim／現行 spec 已採信且 BuildId 相符的候選排除檔案量測；完整 input manifest 與 selection evidence 綁定不變，未知 seed 與普通檔案仍量測。新增先紅後綠 regression，無 schema／migration 或 gate 定義變更。

- 修正 Core 形成 ship 後的新 shared Git object 因私有 sharedRepository 模式而令 integration UID 讀取被拒：container checkout 交付前，將 approved shared object store 收斂為既有 layout 的目錄 0755／檔案 0444；私有 job admin／objects 保持原保護模式。新增 Core 寫入、不同 gate UID 讀取與 shared object 拒寫的 hardened root regression。

- 修正修復回饋的 PEM 整區塊遮蔽（實際／跳脫換行與缺尾均涵蓋）與 AQ. 憑證遮蔽；沿已採信 Resync lineage 綁定最近 builder attempt 的 gate／review／ship Fail，維持 claim／stage 邊界。新增合成資料先紅後綠 regression，無 schema／migration 或 gate 定義變更。

- 將 E 的 setgid 範圍窄化為私有 Git admin／object 目錄，普通 checkout 目錄維持 0750，避免新建 0700 測試輸出繼承成 02700；保留原 0700 安全斷言與原始 cohort 範本。

- 修正 hardened 容器未授予 CAP_FSETID 時，root 的 chmod 會靜默清除 Core group setgid：建立私有 Git／object 目錄時重用隔離子程序，以該 gid 設定並驗證 2750；父程序 credentials、容器 capabilities、wrapper 與 C6 不變，root regression 使用正式六項 capabilities。

- T1 修正包保留 R50 workflow 展開；Plan review 由 Core 補缺漏 subject（不符仍拒收），依 R53 僅保留模型獨立性、不套 reviewer tier。gate Fail 將失敗測試與 panic 首行經 scrub 後寫入既有 findings_json（20 項／2KB），builder 修復 prompt 帶入前次 attempt 的 gate／review findings。UID worktree 預設 Git sharedRepository=0640 與 Core group setgid，預建私有 object fanout，避免 umask 077 commit 令 Core 失去 HEAD／index 與 object 讀權；保留 C6 與路徑隔離。無 schema／migration 或 gate 定義變更。

- 依 R50，coverage 使用一般 ship／merge 授權與 integration AC；撤回 R47 的無 ship gate 適用性及結案停點。planner 依 workflow 展開獨立 review 與 generator stages，接通派工、選模與 evidence 收取；generate/select 只 ship 勝出者，保留原 gate、Done 與 satisfy_until_done 契約。無 schema／migration 或 gate 定義變更。

- 修正 Plan review 在 independence=None 時允許 planner 自審的漏洞；一律排除原模型，再套用更嚴獨立性。無 reviewer 時提供可查詢、可經授權更新恢復的受阻原因。低風險及未要求 review 的採納恢復 d138f8d 原路徑，新原子交易只供高風險且要求 review 使用；本機 test gate 啟用 test-support 並保留完整輸出，確保 M4 planner 中斷回歸實際執行（R44 增量修正）。

- 補齊高風險 Plan 的獨立 reviewer 派工、精確 Plan subject 輸出契約、Fail 後同模型修訂與有界 retry；review Pass 才以單一交易寫採納 decision，重啟可冪等前進至 build。保留 review 守衛與 M1～M4 期望，無 schema／migration 或 protocol／wire 變更（R44）。

- 修正非空 gate scope 導致 cohort report JSON 無法以既有 `CohortReportView` 解析的相容性退化；scope 保留於 inspect 與文字附錄，JSON 格式不變。

- 修正真 gate 的 /claim TMPDIR 暴露的 M5 T0 fixture 與 UID root-suite mock 暫存路徑問題；保留產品資料 mount 守衛及原 M4 測試／全部斷言，新增先紅後綠 regression，並將實際 /claim mount 納入零模型完整掃描。

- 依 owner R40～R43 修正 Container CargoTest 活躍期間的 adopted zombie 回收，保留主程式狀態與驗證；layout 測試 helper 改 euid／egid 並登記精確差異；三種 image 補 rsync／system node，integration revision 2 加 --no-fail-fast。無 schema／migration，既有測試斷言不變。

- 補齊 gate scope 從 terminal 到 store／inspect 的 daemon 收取接線；保留既有 domain 轉換及 exit-based gate 判準，真 Core regression 證明 nonzero 仍為 Fail，無 schema／migration 變更。

- 修正 changed-crates base 的交付鍵，保留 wrapper 對 THALA_* 的防線，新增完整 wrapper 啟動與 scope payload 保存的先紅後綠 regression。

- 依 R39／R39-a 隔離 Container CargoTest 測試的 Git object 環境、關閉 incremental／debuginfo；unit gate 以 candidate/base diff 選擇變更 package，保守退回 workspace 並持久記錄 scope；integration 維持全 workspace，無 schema／migration 或 M1～M4 測試期望變更。

- 補齊 planner 骨架的 candidate ref／ship candidate 必要操作，避免 candidate 採納後 gate 與 review 因缺 live ref 卡住。

- 補清 planner 對 privileged/irreversible git 風險與正常受控收尾的判斷說明，保留高風險 Plan review 驗證。

- 依 R38 為容器內 UID 分離的 Claude job 啟用 bypassPermissions，修正真 builder 無法執行 cargo、commit 或交付 payload；host／Windows 與 OS 隔離不變。

- 修正真 harness job 的輸出指示：planner 取得依 claim facts 預填的 Plan JSON 與嚴格契約；builder／reviewer／selector／integrator 明列交付格式與工作目錄資源。僅改 daemon prompt，相容熱切換，無 schema 或 migration 變更（R37）。

- 新增 runbook：容器內 claude 改用長期 token（`claude setup-token`），避免 OAuth 輪替衝突與重複計入 DataSupplement（`docs/runbook/m5-claude-long-lived-token.md`）。
- 依 R35 在 M5 fault-gate／T0 rehearsal seed 清除繼承的 RC gate，再寫入 fixture 宣告，避免 G18 integration gate 使假 planner 被拒；保留 fixture 自有 integration 語意，新增 G18 前後真 tree regression。

- 依 R34 讓 prod／ci-release／ci-test 依 RC Cargo.lock 內建全 target 的唯讀 vendor 與 SHA256 清單；container builder／gate job 使用離線 Cargo source replacement，缺 vendor 或依賴變更時 fail-closed，host 行為保持不變。
- 新增 G18 的 unit／integration cargo-test gate，補真 Core bootstrap regression、斷網 image 實測 driver、§13.5 授權與 runbook；M1～M4 既有測試期望不變。

- Require exact byte-for-byte matches for benign host egress stderr lines; preserve tshark lookalikes and fail status/verdict closed.
- Stream host egress stderr filtering, fail closed on pending or timed-out fragments, and retain only exact confirmed benign lines.
- T0-13 合入 R30／R31 修正後重建專用 rehearsal images，120 秒容器場次的包絡、完整旅程／B-11、確定性與 blocker 四案全通過；保留逐場證據、清理讀回及編排者專用 1800 秒命令，正式驗收尚未執行。
- 強化 T0-13 `--out` 隔離守衛：拒絕 `$HOME/thala-host`、`$HOME/.thala-cred-src` 及指向兩者的目錄或輸出檔 symlink；輸出檔以不跟隨 symlink 的方式開啟。
- 依 R32 讓 T0-13 每次獨占建立全新輸出目錄與輸出檔，寫入前驗證 fd／路徑 inode 及單一 hard link；既有目錄和建立後替換的 symlink／hard link 均以零寫入拒絕，重跑改用新目錄。
- 依 R33 將 T0-13 輸出建立與寫入固定在已驗證的目錄 fd，檢查新目錄 inode、owner 與 `0700` 權限；新增父目錄替換後仍寫入原目錄 inode 的 regression，並記錄已接受的同 UID 父目錄競態。

- 修正 M5 並行 claim 收取：採認退出觀測時有效的同 repo worktree 登記，避免 Deleted 持久化與實體清理交錯造成 BranchMutation 誤判；未登記、他 repo、晚登記與 launch 前已刪除的路徑仍拒絕。

- 修正 M5 T0 第二輪整合測試接線：假觀測引用正式 JEV host 常數、fake Docker inspect 提供容器 Name，並驗證正式 generator 重算後的凍結 digest。
- Record the WP18 B-3 authorization for Resync candidate-ref idempotency and the same-schema ReleaseSwitch gate, with exact §13.5 scope and regression guardians.
- Keep INJ-10 readback safe while Core has no jobs and detect its gate marker independently of later jobs.
- Keep trial-envelope usage fail-closed for every Unobservable record, even when a frozen route or global p90 estimate exists; retain explicit zero-token metered records and zero local-gate bookkeeping behavior.
- Require INJ-10's reviewer result to be terminal and collected before injecting at the live candidate-test lease boundary; parse Resync lineage using its canonical tagged shape.
- Preserve the original Resync candidate-ref creator when a successful CreateCandidateRef confirms the same live ref.
- Determine INJ-09 closure from durable claim/job readback and drain counters when the status projection is stale; classify only its owned final-approval action using the lane signoff.
- Make INJ-10 wait for the candidate-test probe's job-bound clean first-scan marker while its candidate-test lease remains live.
- Fix the F-GC2 fixture claim target so the managed repo snapshot is available for the active-job refusal check.
- Wait for the GC2 managed target-tip snapshot before asserting the active-job gc-readback refusal.
- Use a schema-6 compatible hot-upgrade fixture for CZ6's freeze-gate assertion.
- Correct the fixture build regression's repository-root lookup.
- Add bounded readback diagnostics for CZ6 promotion timeout and GC2 post-drain snapshot state.
- Supply the target-snapshot probe response in all fault-gate regression mocks.
- Match the GC snapshot polling predicate to its reported availability fields.
- Fix the INJ-02 fake recovery fixture so its Pi reviewer waits at the injection boundary.
- Close the Git effects gate during same-schema release switches.
- Classify GC readback refusal reasons from safe stderr tokens as well as stdout.
- Check GC readback's durable drain counters before exit-gate so active-job refusals are identified from their authoritative count.
- Ignore only zero-token, unobservable local-gate bookkeeping during trial-envelope attribution; reject any metered local-gate usage.
- Install the recovery-specific Pi reviewer hold into the disposable harness so INJ-02 kills the daemon while its reviewer is still running.
- Read the Pi review hold's case scenario directly; the root-only active lock remains unreadable to the ordinary harness UID.
- Verify the recovery target through readable `/proc/<pid>/comm`, avoiding a CAP_SYS_PTRACE dependency when checking another UID's daemon.
- Hold the routed Pi reviewer during both INJ-02 and INJ-03 so restart injection meets the intended running-reviewer precondition.
- Price unobservable trial usage from frozen route p90 reservations, fall back to the frozen global p90, and report estimated trial jobs.
- Report claim-scoped candidates, candidate refs, and reviewer payload on INJ-02 timeout; preserve readback compatibility with minimal read-only regression stores.
- Write structured Pi fake reviewer findings to the job payload file so recovery tests exercise the complete evidence collection contract.
- Report safe INJ-02 closure, active-job, result, and evidence counts when claim collection times out after reviewer convergence.
- Include the INJ-02 required questions, evidence verdict/subject, stage, and result mismatch in bounded closure diagnostics.
- Explicitly reject INJ-02's unused ship-candidate authorization question after recovery evidence passes, then complete the disposable claim cleanup.
- Wait for Core to consume the INJ-02 reject AnswerRequest before cleanup, avoiding a decide/cancel race with a still-open question.
- Report INJ-02 answer request outcomes and decision kinds when the Core receipt wait expires.

### Added
- M5 WP18 B-3：GC fault fixtures 先以原始 image source tree 產生凍結包，再加入 unit gate 測試提交，避免測試用 gate 改動破壞凍結包基準。
- M5 WP18 B-3：GC fault fixture 在確認 active-job 拒絕後釋放假 builder，並辨識 product 回傳的純文字拒絕原因，避免測試停留於 fixture 前置階段。
- M5 WP18 B-3：GC fixture 在狀態投影標示 stale 時，以唯讀 store closure 與 active-job 狀態共同確認 claim 收斂。
- M5 WP18 B-3：未指定 runtime 容器時，F-SEC2 使用受控的暫存 prod 容器取得安全設定快照，避免檢查不存在的固定名稱。
- M5 WP18 B-3：F-SEC2 將 Docker capability 的 `CAP_` 前綴正規化後再與 baseline 比對。
- M5 WP18 B-3：注入測試補齊 Pi 的通用 credential source 與 Vertex 假 profile，讓獨立 reviewer 的可用性與 JEV model context 對齊；前置條件失敗時輸出遮蔽後的 route/build 摘要。
- M5 WP18 B-3：注入測試以 daemon runtime ID 對齊 Core 與 builder 身分（與 init container ID 分開），並透過可讀的 `/proc` metadata 驗證 Core PID，不依賴 `CAP_SYS_PTRACE`；容器操作失敗時只輸出限長錯誤摘要。
- M5 WP18 B-3：INJ-01 遇到 stale status projection 時，以只讀 store closure 與全域 active job 數確認結案，避免把已結案 claim 誤判為仍開啟。
- M5 WP18 B-3：fake freeze 為注入 driver 自己執行的流程命令補齊依規格的 command map，區分 Submission、需分類的 cancel 與自身已記錄的非計入操作，保留未分類動作檢查。
- M5 WP18 B-3：operator audit 未通過時只輸出摘要欄位與標準化命令名稱，不列 operation ID 或旗標值。
- M5 WP18 B-3：Core-kill fixture 先在 claim 仍 active 時 drain 並將無 claim 的 drain 記為 ManualRetry，再結案 claim；cancel 依既有 claim 綁定分類，最終 operator audit 仍拒絕其他未分類操作。
- M5 WP18 B-3：INJ-02 recovery driver 以 daemon runtime ID 比對 reviewer job，並在 daemon SIGKILL 後確認 daemon runtime ID 保持不變；init container ID 繼續獨立驗證。
- M5 WP18 B-3：INJ-02/03 recovery fixture 預留四個 sequential stage workspaces，並將 ci-test runtime 全域 concurrency 固定為 1；避免 planner/builder 的保留 worktree 阻斷 reviewer precondition。
- M5 WP18 B-3：INJ-02 前置條件失敗摘要加入 claim-scoped candidate-ref 診斷，定位 local gate worktree 準備失敗；查詢相容於最小 regression database。
- M5 WP18 B-3：注入 claim 保留 plan 必要的 candidate-ref 操作並授權建立，使 unit-gate 與 reviewer worktree 可解析已接受 candidate commit。
- M5 WP18 B-3：通過用的 worktree-exec gate fixture 依 pin 套件名註冊 entry module，使 gate 的 package observation 與 candidate build binding 可驗證。
- M5 WP18 B-3：Core-kill regression fixture 將 INJ-01 builder mock 對齊 Claude Haiku route；claim fixture regression 保留 driver 必需的 candidate-ref 授權。
- M5 WP18 B-3：INJ Pi fake harness 對 Argon 回報非零 native usage，讓試跑包絡可按 frozen model/profile 歸屬並觀測用量。
- M5 WP18 B-3：Core-kill precondition 診斷可處理尚未建立的 claim projection；INJ-04 的 authorization concurrency 與三個 active claims 對齊。
- M5 WP18 B-3：INJ recovery fake Claude 依精確 claim goal 與 runtime job ID 套用目標場景；不讀取受 Core UID 保護的 state DB，並保留錯誤 goal 不套用的隔離檢查。
- M5 WP18 B-3：INJ-03 初次啟動與 `up --resume-fresh` 都傳遞 ci-test Claude／Pi shim 路徑，確保重啟後仍使用可觀測、可歸屬的假用量。
- M5 多 claim 並行自我開發試跑（`feature/m5-core`）：規格 `docs/m5-spec.md` 暫定版（r5，owner 裁決 m5-owner-1～26 已寫入）；工作包依規格 §13 推進，完整條目由 WP19 定稿。
- M4 容器化自我開發與真實環境出關（`feature/m4-core`）：完成單一 Docker 容器部署（`thala-init`、volume 組配與憑證／skill 世代同步）、host 端 `thala-ctl` 與 M4 `thala` 子命令、Core hot release 與 C8-D 自動回退／備份還原、C9 `thala-installer` 十七步取代、quota／API budget 與 pi fallback、本機 CAS merge 與 GitHub conditional refresh、逐 attempt UID 隔離與真實 harness 容器實機驗證（詳見 `docs/m4-exit-report.md` 與 `changelog.d/m4-core.md`）。
- M4 本機 prod image 內含 agy（本機檔來源 `THALA_AGY_FILE`，sha256 核對）與 pi（npm lock 安裝、Anthropic `claude-haiku-5-5` 測試 profile、API budget 72,000 kilo_tokens）；詳見 `changelog.d/m4-core.md`。
- M4 WP0a 骨架：`docs/m4-spec.md` 暫定版納入 naming lint；`rust-toolchain.toml` 鎖 1.96.1；CI container job 骨架（只 build）與 `docker/Dockerfile` 佔位；`code_paths` 加 `docker/**`、`scripts/container/**`。
- astra 對抗審查修正：V1 `recursive_triggers`、V8 對帳綁 parent、live tip、evidence 最新一筆判定、`HeadMerged` 身分、全域並行統計。
- 建立 `paulsha-thala` repo 骨架：conventions 1.0.17、Rust CI（Linux fmt/clippy/test＋Windows runner）、計畫 v0.3.10 與 M1 規格放在 `docs/`。
- 完成 M1 核心交付：`thala-domain`、`thala-store`、`thala-testkit` 三個 crate；V1～V8、SQLite append-only store、typed workflow、下一步推導、C1／C3／C7／C9 fixtures、失效矩陣與 Linux／Windows 雙平台 gates。M1 目前是 library，尚未提供使用者 CLI 或 daemon。
- M2 核心（候選 surface、gate 權威、C2＋#501、C4、#1302、worktree schema、`thala-git`）：規格 `docs/m2-spec.md` 定稿並與實作對齊（§13.8 偏差表）；`thala-git` 以系統 git CLI 實作，最低 git 2.38。
- M3 Bootstrap Execution（`feature/m3-core`，尚未出關）：WP0～WP13 已合併（`thala-daemon` 的 daemon、wrapper、process tree、gate runner、skill 掃描、三 harness 命令表與 discovery、monitor、worktree 建立與清理、Core 迴圈、`thala` CLI 與 doctor；migration 0004）；E4 與 E8 未完成，見 `docs/m3-exit-report.md`。
- M4 PR #6 GitHub CI 修正（`m4-ci-fix`）：Windows 上有根無磁碟代號的 skill 路徑（`/skills/x`）改以絕對路徑判定，mechanical skill 觀測不再誤標 unparsed；pack 發佈的 fsync 在 Windows 以寫入模式開檔（唯讀屬性暫時解除再恢復），目錄不 fsync；FIFO、容器 job 環境白名單、wp14 容器驅動等 Linux／Unix 專屬測試加平台限定並註明規格依據；thala-init 寫完即 exec 的 5 個 lifecycle 測試改用事先提交的 fixture 腳本，消除 ETXTBSY；container CI job 建 image 前釋放 runner 磁碟。
- M4 PR #6 第二輪 CI 修正（`m4-ci-fix2`）：`s17f_5` 持久化路徑的單次處理上限放寬為 900 毫秒（Windows runner 無 /dev/shm，故障檔落實體磁碟 fsync），最短退避 1 秒仍可分辨 daemon 是否睡過退避。
- M4 PR #6 第三輪 CI 修正（`m4-ci-fix3`）：Windows 整合測試四項——`capacity` c6 依 m3-spec §12（平台 Linux、非出關 smoke）限定 Linux；pi discovery 測試改依執行順序比對（Windows PID 不遞增）；c4 #1302 parity 在 Windows 比對前正規化 worktree 路徑；c5 容器 image 預設設定測試限定 Linux（設定只供容器內 daemon 讀取）。
- M5 WP18 B-3：F-CZ6 改從 `drain status --json` 讀取 active job 數，使用該命令的計數契約判斷 release switch 後的閒置狀態。
- M5 WP18 B-3：fake injection 成功收斂後，只將本 case 的 cancel／drain 操作依 ManualRetry 分類，再檢查 operator audit。
