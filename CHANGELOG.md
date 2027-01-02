# Changelog

本專案所有重大變更都會記錄在此檔案。

格式基於 [Keep a Changelog 1.1.0](https://keepachangelog.com/zh-TW/1.1.0/)，本專案遵循 hamanpaul project policy v1.0.17。

## [Unreleased]

升級會把資料庫更新到 schema 9，0.0.11 與更早的版本無法再開啟。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

### Added

- 同一個 issue 的後續 claim 會收到先前 claim 的裁定、退回原因、阻礙與合併過的做法，見[同案經驗](docs/same-issue-experience.md)。`inspect` 可查每個 job 收到的內容，`workflow stats` 比較有附與沒有附的成效。

### Changed

- preflight 的測試改用 `scripts/run_workspace_tests.py` 並行執行，項目不變，時間約為原本的三分之一。

## [0.0.11] - 2027-01-02

資料庫維持 schema 8，從 0.0.10 升級不需轉換資料。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

已經卡在衝突核准的 claim，升級後會再問一次，核准後即可繼續。

### Fixed

- 合併衝突的解法核准後可以繼續合併，不再反覆詢問同一題並擋住後面的 claim。影響解法改到衝突範圍以外，或檔案無法比對範圍的情形。
- 檔案只設 `-text` 時，衝突照一般文字檔比對範圍，不再一律要求核准。
- 駁回衝突解法後，由 builder [依理由重新解決](docs/m7-blocked-resume.md#核准或駁回衝突解法)，以前會再問同一題。
- 衝突需要解決第二次時，builder 的產出會被收下。以前起點與預期不符，結果一律捨棄。

## [0.0.10] - 2027-01-02

資料庫維持 schema 8，從 0.0.9 升級不需轉換資料。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

`submit --dry-run` 的輸出多一段 `workflow_preview`，送出時會忽略。送件檔若指定了和任務類型預設不同的 `workflow`，需要補上 `workflow_reason`。

### Added

- 送件時依任務類型選用工作流程。在送件檔填 `task_class` 即可，改用別種流程須附 `workflow_reason`，理由會保存並列入 `workflow stats`。`--dry-run` 顯示選用依據、至少需要的 job 數與 budget。使用一般流程的既有送件檔與授權範本不需修改。
- `thala workflow stats`：統計六種工作流程的觸發率、成效與對應的 issue，並提醒長期只用同一種流程、或同一個 issue 用了很多張一般 claim 的情形。只讀資料庫，過去的 claim 也能統計。

### Fixed

- 進階工作流程可以從送件一路跑到合併：
  - 多案擇優與兩兩比較加入獨立審查。審查未過時從選定的方案接著修，不再無止境重做。
  - 每個方案的 builder 會知道自己是第幾個，以及先前的方案，避免做法重複。
  - 調查研究與拆成子 claim 可在送件檔以 `children` 列出子 claim，全部完成後由父 claim 整合、審查與合併。
  - 子 claim 不再被要求通過合併前的 gate，改由父 claim 執行。
- 多張 claim 同時進行時，不再因為保留中的 worktree 數達到授權的並行數就停止派工。派工前的檢查改用設定的 `worktree_capacity`，授權的並行數只限制執行中的 job。
- `toolchain_executables.python3` 指向虛擬環境時，job 內的 `python3` 看得到該環境的套件，和 gate 一致。以前會退回系統環境。

## [0.0.9] - 2027-01-01

資料庫維持 schema 8，從 0.0.8 升級不需轉換資料。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

### Added

- [`thala-ctl cleanup`](docs/cleanup.md) 清理這個部署升級後不再需要的舊版本。預設只列出，現役、退回目標與使用中的版本一律保留。升級、退回與清理不再能同時進行。
- `deliver` 可以在合併前[核對 PR 是否符合 issue 原意](docs/intent-check.md)。自動合併的 repo 判為不符時會停下來。離線驗證未達可以取代核准的標準，只當額外的煞車。預設關閉，只對公開的 repo 送出資料。
- [`thala-ctl deliver`](docs/deliver.md) 把受管分支經 PR 送進上游：併入上游、preflight、push、等 CI 與審查，預設停在可以合併。中斷後重跑會接續，不會重開 PR 或重複合併。
- [新增 harness 或模型的流程](docs/runbook/add-harness-or-model.md)：從評估、映像、憑證、實際驗證到開放派工與移除。

### Changed

- `reload` 會等新的 daemon 就緒才回報 `OK`，直接部署與單一帳號容器也會等 Core 載入。逾時回報 `FAILED`。以前送出訊號就返回，緊接著的命令可能被拒絕。
- [開發順序](docs/m7-roadmap.md)改為新的 M8：合併流程自動化、依任務類型選用工作流程、同案經驗、不中斷升級與跨主機管理。

### Fixed

- Claude 用 Bash 讀取必讀的 `SKILL.md` 時，不再誤判為沒有讀取而重試到次數用完。
- Codex 的快取 token 分開記錄，不再全部算成一般輸入。預算與總量不變，之前的紀錄不會改寫。
- 啟動失敗留下的資料夾在 claim 結案後會清理，以前會一直留著。直接部署與單一帳號容器封存時也不再留下登入檔。

## [0.0.8] - 2027-01-01

資料庫維持 schema 8，從 0.0.7 升級不需轉換資料。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

Codex 登入若是從平常使用的那一份複製來的，請改用 Thala 專用的登入，見[直接部署的安裝步驟](docs/runbook/direct-install.md#放入憑證與-repo)。

### Changed

- [開發順序](docs/m7-roadmap.md)把 JEV 自動判斷移出 M7，接下來只剩跨主機管理。

### Fixed

- job 執行中換新的 Codex 登入會存回 Thala 的憑證，約 10 天後不再登入失敗，也不必重新同步。`sync-creds` 遇到較舊的來源會保留 Thala 的登入。適用直接部署與單一帳號容器。
- [直接部署的安裝步驟](docs/runbook/direct-install.md#放入憑證與-repo)改用 Thala 專用的登入。原本的 `sync-creds` 範例一定會被拒絕，也會複製平常使用的登入。

## [0.0.7] - 2027-01-01

資料庫維持 schema 8，從 0.0.6 升級不需轉換資料。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

`adversarial_review_limit` 從這版起真正累計。值設得很低的授權會比以前早請主 agent 決定，可視需要調高。

### Added

- **主 agent 可以附說明裁定審查意見。** 用 `ruling` 回答時，說明會交給之後的 builder 與 reviewer，不會再為同一個衝突來回，見[回覆 builder 回報的阻礙](docs/m7-blocked-resume.md#回覆-builder-回報的阻礙)。
- **審查會收斂。** reviewer 為每項意見標示嚴重度，輕微意見不阻擋，審查失敗兩次後中等意見也不再阻擋，核准時一併列給主 agent，見[審查怎麼收斂](docs/m7-blocked-resume.md#審查怎麼收斂)。

### Changed

- `CLAUDE.md` 的部署說明改為可直接部署或用容器部署。
- [開發順序](docs/m7-roadmap.md)縮小 M7 的範圍，只留會卡住 claim 或一直耗用額度的項目。

### Fixed

- 修訂 spec 後不再停在反覆規劃。新版隨第一個以它為準的 plan 生效，接著重新建置與審查，高風險的 plan 仍會先送審。builder 產出與舊 candidate 相同的內容時，沿用該 candidate 並依新版重新審查。
- 修訂 spec 的版本必須高於已提交的最高版本，較低的版本以前會被收下但不生效。
- 審查意見只能靠改 commit 訊息滿足時，直接請主 agent 決定，不再重試到用完。reviewer 也不再對 commit 訊息、作者與 trailer 提出意見，除非驗收標準明確要求。
- 審查輪數上限 `adversarial_review_limit` 改為累計修復過程中的失敗次數。以前每次修復後就歸零，等於沒有上限。
- 答案檔有不認得的欄位時會拒絕並指出是哪一個，不再默默捨棄。
- Core 主迴圈遇到寫入或查詢失敗時不再結束。磁碟滿、唯讀或 I/O 錯誤會暫停派工並逐步拉長重試間隔，恢復後自動繼續，其他錯誤印出後下一輪再試。以前連續失敗會用完重啟次數，之後要人工重啟。
- CI 的 `python` 工作先安裝鎖定版本的 Rust，避免臨時下載失敗造成量測工具測試偶發失敗。

## [0.0.6] - 2026-12-31

資料庫維持 schema 8，從 0.0.5 升級不需轉換資料。`rollback-runtime` 會還原升級前的備份，升級後寫入的資料會放棄。

### Added

- **重試用完後由主 agent 決定下一步。** claim 改為待處理並立刻列入 `decision-queue`，可[再給幾次、換授權名單內的其他模型或撤回](docs/m7-blocked-resume.md#重試用完後的選擇)，不必修訂授權。等待期間讓出合併位置，已完成的 candidate 與 evidence 都保留。
- **權限有限的主機也能用一個容器管理多個 repo。** [單一帳號容器](docs/runbook/container-shared.md)以你的帳號執行，不需要 root 或額外的 capability，增減 repo、同步上游、暫停、升級與退回的操作和直接部署相同。原有的多 UID 容器不變。

### Changed

- README 縮短為用途、安裝、常用指令、量測結果與文件入口。完整指令移到[CLI 參考](docs/cli.md)，欄位說明移到[設定](docs/configuration.md)，並新增[直接部署的首次安裝](docs/runbook/direct-install.md)。
- [架構圖](docs/architecture/README.md)依 0.0.5 重新核對，補上直接部署與多 repo 的流程，並標明兩種部署的差別。
- 開發順序只保留未完成的項目，orchestrator skill 與容器操作步驟改用現行指令。

### Fixed

- 直接部署手動以 `up --fresh` 安裝時會建立安裝識別，之後的 `up --resume-fresh`、重啟與升級不再被拒絕。
- 容器部署的 `thala-ctl --help` 會列出 `pause`、`resume` 與 `m5`。
- `drain`、`intake`、`budget`、`retention`、`forge` 與 `volume` 的說明不再標示「尚未實作」。

## [0.0.5] - 2026-12-31

升級會把資料庫更新到 schema 8，0.0.4 與更早的版本無法再開啟。升級前請完整備份，步驟見[升級與還原](docs/m7-multi-repo-upgrade.md)。

### Added

- **暫停與恢復單張 claim 或整個 repo。** `thala-ctl pause` 和 `thala-ctl resume` 會排入請求，Core 每輪收取結果後按序套用。執行中的步驟照常做完並保留成果，未啟動的預留會釋放，合併位置讓給後面的 claim。暫停不扣重試，重啟後仍有效，恢復後從下一步接續。用 `--wait` 可等到完全停下，逾時仍保留請求。
- `status`、`next-step`、`repo list` 與 monitor 可查暫停的狀態、理由和仍在進行的工作。monitor 既有請求的回覆格式不變。
- Linux 同 UID 直接部署的 `upgrade-runtime` 會提示新版新增但尚未設定的欄位，以及仍沿用舊預設的變更。保留自訂值與 repo 登記，不改寫 `daemon.json`。

### Changed

- **結案紀錄累積後不再拖慢 Core。** 已完成收尾的 claim 不再每輪重讀，daemon 改為按 repo 盤點殘留的分支與 ship ref，未完成的清理仍會重試。
- 隨版的調度策略將 claude 週額度守門線從 85% 調為 95%。其他訂閱與預留後至少剩 10% 的規則不變。既有安裝需手動切換策略。

### Fixed

- 已完成的 claim 在合併後不再少算整合 gate。`next-step` 與 monitor 的驗收進度依結案紀錄顯示，既有紀錄也適用。
- `sync-target` 在抓取前先檢查物件庫權限，列出前 20 項異常、總數與建議權限，避免快轉後才發現權限問題而暫停 repo。
- 同時設定多個 pi profile 時，Core 依模型所屬 profile 的餘額判斷能否派工。
- 同 UID 直接部署沒有獨立的 forge UID 時，`doctor` 顯示「forge 查詢不適用」，健康檢查略過 forge 刷新。
- 修正 Windows 備份資料庫時因唯讀檔案同步而被拒絕存取的問題。

## [0.0.4] - 2026-12-30

### Added

- **一個服務管理多個 repo。** Linux 同 UID 受管直接部署可讓多個 repo 共用 Core、SQLite、agent 名額與全域額度。各 repo 有自己的 checkout、worktree、目標分支、gate 和合併佇列。`status`、`decision-queue` 和 `doctor` 會標示 repo。
- **新增與移除 repo 不用重啟。** 用 `thala-ctl repo add` 登記、`repo list` 確認載入進度。該 repo 沒有未結案 claim、未完成的 git 操作或存留的 worktree 時，可用 `repo remove` 取消登記。原有 checkout 和歷史都會保留，中斷後也能用保留的 checkout 重新登記。
- **每個 repo 可設定[送件授權範本](docs/m7-repo-template.md)。** 用 `submit --from-template` 補齊授權，搭配 `--dry-run` 預覽完整 JSON，核對後再送件。
- **同步上游時保留受管提交。** `thala-ctl sync-target` 可將指定 repo 的目標分支快轉到上游，分岔時會停止。同步期間其他 repo 仍可派工與合併。
- 用 `thala-ctl seed-repo --repo` 可指定種入對象。多 repo 也能查核預留、登記介入、處理隔離事故及停機還原共用資料庫。健康檢查會分別判斷各 repo 的 forge 刷新是否逾期。

### Fixed

- **大型 repo 的審查與 gate 共用 256 MiB 的 baseline 讀取上限。** 無法量測 BuildId 時不扣重試次數，首次自動重派，同一 stage 連續兩次失敗才停派。可從 `status` 和 `doctor` 查明原因，更新授權後再派。
- **[工作受阻後可以接續](docs/m7-blocked-resume.md)。** 登入、執行設定或未引發隔離事故的沙箱失敗時，修復環境並明確修訂該 claim 的授權即可再派一次。重試或對抗審查到達上限時，提示會列出用量、最低新值和修訂指令。
- **已取消的工作正確顯示為已結案。** 取消或退回 claim 後，`status` 立即顯示結案結果，不再列出先前的下一步或提示投影過舊。
- builder 可回報與 spec 衝突或無法靠改檔解決的審查意見。Core 確認檔案未變後，把 evidence 和理由交給主 agent，保留重試次數。理由最多 2,000 位元組。
- 所有審查意見都被駁回時，主 agent 逐項確認後再交 reviewer 複審同一個 candidate。高風險 plan 在採納前變更授權時會重新核對審查要求。
- 暫時查不到 Git 資料時保留已核准的 plan 和預留的 gate。主 agent 拒絕最終核准時，Core 記錄理由並結案，下一張 claim 可接續合併。
- 選模紀錄分開標示限流和 5 小時額度耗盡。啟用選模策略後，週額度恢復的模型在沒有其他合格候選時可再次選用，已預留的 job 也會保留。
- pi 使用單一 API profile 且未啟用選模策略時，Core 會保留已預留最後一份 API 預算的 job。其他 job 不能動用這筆預算。
- 額度 snapshot 的溢位分頁損壞時，Core 能指出並隔離該筆資料，其他有效紀錄仍可讀取。
- 直接部署匯入 repo 後，安裝程式會等新的 daemon 啟動並通過健康檢查，再驗證資料庫狀態。重新載入與等待就緒合計最多 60 秒。
- CLI 會說明設定檔開啟失敗的原因、JSON 錯誤位置或無效欄位，並區分資料庫維護中、schema 較新及需要 migration。Linux 同 UID 受管直接部署的 `status` 和 `doctor` 會提示離線讀取，離線時 `doctor --strict` 以 3 退出。
- Core 遇到相同的 repo、checkout 或 gate 錯誤時只記錄一次，內容改變或恢復後再出錯才重記。
- Linux 的 agent job 會定期回收已結束的孤兒程序。磁碟可用空間量測失敗時，`thala-ctl` 會指出路徑，對運作中的服務開啟 `HostDiskLow`，以 4 退出。

### Changed

- GitHub 退避期間的監控延遲測試與 TestPilot 採用相同標準。p95 不超過同一個 daemon 基準的兩倍，或低於 40 毫秒即通過。
- 改善平行測試的 Git 物件、子程序與 TCP 探針隔離，避免週期探測覆寫前一輪結果。Python gate 納入 wp4a2 回歸。

### 升級注意事項

- 既有單 repo 設定可以沿用，容器部署維持單 repo。多 repo 僅適用於 Linux 同 UID 受管直接部署，請只加入可信任的專案，並將主機端 `thala-ctl` 一併換成同版。
- 首次轉換前請依[多 repo 升級手冊](docs/m7-multi-repo-upgrade.md)做完整離線備份。即使新 repo 尚未送件，原 repo 也可能寫入新版 gate 鍵。從第一筆多 repo 寫入起，退回舊版須還原轉換前同一時間點的完整備份，備份後的變更會遺失。

## [0.0.3] - 2026-12-30

效能版。PATCH 版號對應一個功能批次完成；資料庫版本與通訊協定都沒有變更。量測方法與適用範圍見 `docs/performance.md`。

- **歷史紀錄多時，查詢與判定更快、更省記憶體。** 以合成的大量歷史量測：Core 每輪重讀 snapshot 從 5.7 秒降到 7 毫秒；外連判定從 5.9～21.9 分鐘降到 0.13～1.2 秒，記憶體降到 1/80～1/5。紀錄少時差距會小很多。
- **執行檔縮小約一半。** 正式版開啟跨 crate 最佳化並移除符號；當掉時的堆疊沒有函式名稱，要用同一個 commit 重新建置才能對照。
- **完整測試從約 44 分鐘縮短到約 93～105 秒**（同一台開發機）。原有測試都保留。六組測試預設改用測試時鐘，真實等待的版本在發版前執行，清單見 `docs/performance.md`。
- **修正 Windows 的工具探測偶爾卡滿 10 秒、查不到版本。** 啟動 Core 與工作的 wrapper 不再占住探測命令的輸出管線。
- **新增 TestPilot plugin**（`testpilot/`），量測與比對都能用指令重現。

### Added

- 新增 M7／M8 開發順序、待裁決事項與現況盤點。

### Changed

- 舊的 snapshot 內容分頁毀損或無法讀取時，恢復指出是哪一筆，Core 才能隔離它並繼續派工。
- 正式映像檔的建置納入 `.cargo/config.toml`，讓映像檔中的 SQLite 也停用全域記憶體統計。
- 工作區測試在每批開始和結束時各印一行，逾時中斷後可從紀錄看出是哪一批未完成。
- 逐列核對帳本的兩個入口在除錯和測試建置中檢查序號不倒退，防止日後的查詢漏掉排序。
- branch_facts_round_trip_and_errors 的 Git 夾具關閉自動維護和自動 gc，避免背景鎖檔使前後目錄快照不同。
- 週期探測的兩項測試延長第一輪結果的等待上限到 30 秒，涵蓋 Windows 啟動子行程的時間，登出後的期限維持 5 秒。逾時訊息列出各 harness 的觀測時間。
- Linux 程序樹測試清理獨立 session 時等待同組成員退出，仍由父程序回收，消除訊號送出與檢查存活數之間的競爭。
- 主機外連判定分批核對事件並經標準輸入交付，保留請求格式、session 順序和錯誤優先次序。
- 工作區測試將 m6_agy_quota、trust 和 wp5_periodic 提早排入，避免各約十秒的等待落在最後幾批，測試與忽略清單不變。
- 隨附 SQLite 預設停用 Thala 未使用的全域記憶體統計和 heap limit，減少監控連線間的鎖競爭。TestPilot 核對唯讀交易及釋放頁面的行為。工作區測試錯開 GitHub 更新的三組監控量測，仍遵循明確的執行緒數。
- 縮小退回決定的 JSON 值解碼器，核對兩個讀取入口的值、型別錯誤和位置。
- 分段核對外連事件及收據，保留原始位元組、JSON 陣列摘要和毀損紀錄的錯誤順序。
- 主機稽核逐行核對 UTF-8 並保留最後一筆紀錄，分段核對凍結安裝前檢查及 evidence 清單。
- TestPilot 新增 sample-monitor-cpu，從 403 退避測試分析監控執行緒的 CPU 樣本，沿用原有 p95 上限。
- 報表重用同一連線的查詢，分批釋放已分配的介入紀錄，保留欄位錯誤次序和交易可見範圍。
- TestPilot 新增 probe-process-scope，核對 procfs 和目前 PID，記錄可見程序數與可用 CPU，供安裝演練和完整測試對照。
- Linux 工作區測試將獨立 release 批次的預設並行上限調到 6 條執行緒，仍遵循可用 CPU 和呼叫端的執行緒設定。
- 報表依 claim 將介入紀錄分配給各項目，保留父子歸屬、同序號次序和未歸屬的解碼錯誤。
- TestPilot 新增 compare-cohort-interventions，以相同資料庫比對兩版報表的介入內容、順序、計數與記憶體。
- TestPilot 新增 probe-build-device，僅透過 Linux 核心資訊核對裝置是否離線、是否有可寫掛載及 ext4 緊急唯讀狀態。
- 外連判定讀完歷史後釋放專用唯讀連線的 SQLite schema 暫存，維護鎖仍持有到指令結束。
- TestPilot 新增 probe-egress-cache，核對外連歷史讀取後的 schema 記憶體、唯讀設定及維護共享鎖。
- TestPilot 的 measure-build-storage 在各暫存目錄寫入、同步並讀回檔案，檢出延遲回報的 I/O 錯誤。
- 額度與模型探索的 snapshot 共用模型欄位和陣列的 JSON 編碼，保留字串跳脫、欄位順序及既有摘要。
- TestPilot 新增 measure-build-storage，核對 Cargo 的實際建置路徑與測試暫存裝置，記錄各檔案系統的可用空間。
- 測試暫存樹只在 Windows 分支解除唯讀屬性並標明 Clippy 例外，Unix 繼續只恢復擁有者的目錄寫入權限。
- 以 TestPilot 逐輪核對三種 snapshot 識別碼掃描，保留原有的順序、錯誤與隔離條件。
- 以 TestPilot 檢查 release 測試的獨立資料庫能同時準備，維持 monitor 使用全域狀態時的獨占。
- 唯讀連線核對大量 snapshot 時分批釋放 SQLite 的閒置頁面，保留進行中的交易、游標及原有快取大小設定。
- 補上跨批讀取 snapshot 時的游標、交易可見性與呼叫端分頁快取設定檢查。
- 以 TestPilot 核對技能、release 與 Dockerfile 測試的唯讀暫存目錄已完整回收，且不改動符號連結指向的檔案和目錄。
- 追蹤檔案比對直接合併兩側有序清單，保留重複路徑的最後一筆、前 16 筆差異及省略提示。
- 驗證工作流程時每條依賴只走一次，保留最早發現的循環、起終點及診斷順序。以 TestPilot 對照 16,807 組輸入。
- Cargo gate 讀完建置訊息後釋放原文，命中已追蹤路徑時維持拒絕。按序重複查找改用二分搜尋，工具及執行檔名稱排序沿用借用字串。
- UID 租約與憑證授權逐列核對及解碼，省去整批原始欄位暫存，保留原排序、篩選和 SQLite 錯誤優先順序。
- TestPilot 按函式名稱統計每支執行檔重複例化的位元組數，以利比對縮減效果。
- 工作區測試優先執行耗時較長的配對腳本，C9 改與一般目標同批，保留所有測試與失敗回報。
- 以 TestPilot 單獨核對 26 項配對腳本驗收，涵蓋映像與凍結檢查、隔離、整合 gate 和拒絕條件。
- 在完整排序鍵相等就代表內容相同的檔名、模型及報告清單使用原地排序，保留同鍵但內容不同的紀錄順序。
- 共用技能、啟動輸入與憑證目錄的原始檔名排序，逐筆計算憑證目錄摘要。
- 共用 store 既有的引號解碼，讓 UID、授權、更新狀態及啟動條件的短字串省去格式化配置，維持 JSON 跳脫與錯誤位置。
- TestPilot 在 daemon 個別測試失敗時仍保留完成間隔與失敗名稱，子程序輸出歸入父測試，沿用原有通過條件。
- 提交時依編號、repo 與原始位置計算登記順序，逐筆核對凍結事件並合併已跳過及已提交的鍵，省去排序與重掃。
- 新增登記順序的提交測試，覆蓋數值相同的編號、跨 repo、重複鍵、已提交及跳過的 issue，並以 TestPilot 驗證 8,192 筆反向清單。
- 離線故障測試共用兩種 thala-ctl 模擬程序的讀檔、參數記錄及逐次回覆，維持獨立程序、回傳碼和失敗時的診斷。
- 核對分批載入 snapshot 仍先回報 SQLite 文字欄位錯誤，含 body 和摘要同時損壞、隔離後續讀與不完整 JSON。
- 驗證 runtime snapshot 時沿用該列排序檢查已讀出的序號，保留重複序號及錯誤的處理順序。
- 新增 TestPilot 反例，驗證 C9 測試能分辨 29 秒提早結束及漏掉最後一次探測。
- C9 跨程序測試逐次核對第 9 步的等待與探測，涵蓋第 25 秒重啟、完整 30 秒及最後一次探測，保留系統時鐘對照。
- 比對 snapshot 摘要時直接核對 64 個 ASCII 位元組，保留顯示與 JSON 編碼的字串檢查。
- 部分 daemon 的 GitHub、容器、操作紀錄與試營運準備測試共用空白資料庫範本，新增 TestPilot 的獨立驗證。
- 不同寫入操作共用 SQLite 取鎖、重試與提交程式碼，保留原有交易及停滯期限。
- 組裝 facts、runtime 觀測及寫入交易的部分測試重用同版空白資料庫範本，各次獨立建立連線和稽核觸發器。
- 新增 TestPilot 案例，在其他建置參數固定時分別比較 rusqlite 與 serde_json 對執行檔大小及外連判定的影響。
- 新增完整 GitHub 更新的 TestPilot 案例，分開核對 403、429 與無效回應的監控基準及延遲。
- 按實際需寫入的外連判定筆數配置陣列，維持同一批寫入、單一交易與原有判定順序。
- 離線故障測試的模擬指令重用 CPython 的 JSON 加速器，保留逐次執行、回覆次序和命令紀錄，並對照標準 JSON 的輸出與錯誤。
- 新增 TestPilot 案例，核對本次 daemon 函式庫測試執行檔，逐次記錄 Linux 記憶體峰值與執行緒名稱。
- 修正 TestPilot 彙整 snapshot 首次讀取時找不到時間單位的錯誤，並檢查首次讀取、重讀和 CPU 時間在報告中的秒數與倍率。
- store 的 JSON 解碼改用既有的 serde 介面，移除逐型別列舉的清單。檢查 SQLite 文字、跳脫和錯誤位置。
- 分批驗證 snapshot 後將清空的輸入緩衝區交回讀取端，維持逐列驗證、錯誤及結果順序。
- 新增獨立程序的 snapshot 讀取對照，分開記錄單核與平行讀取的時間和記憶體。
- 減少並行派工、調度策略與授權還原測試重複執行空白庫遷移的成本。原本重啟、檔案開啟與交易檢查仍逐一執行。
- TestPilot 以 `compare-egress-frequent-pinned` 交錯比較事件密集時的外連判定，驗證每輪的處理器、配對及判定摘要。
- 同一份讀取交易內依原有索引核對額度及探索觀測。序號相同或無法確認順序時維持完整排序。TestPilot 報告分列首次讀取與重讀時間。
- 部分 UID 租約及 M5 store 測試使用獨立的空白資料庫副本，保留完整遷移與歷史斷言。TestPilot 以 `test-lease-fixtures` 核對兩組共 214 項測試。
- 正式建置將 `thala-git` 的最佳化等級調為 `z`，保留 SQLite 設定。以 TestPilot 核對兩種架構的七個執行檔、CLI、版本相容性與 git 操作輸出。
- 隔離、保留、派工和寫入測試複製已完成 migration 的空白 main，仍各自建置資料與稽核。TestPilot 的 `test-memory-fixtures` 執行三組共 334 項測試。
- 新增 TestPilot 的 `compare-egress-frequent`，分開比較 8,192 筆 host 事件時的外連判定、執行時間與峰值記憶體。
- TestPilot 可重複執行 claim 關閉與工作目錄清理，核對首次 gate evidence 及實際清理結果。
- store 三個共用測試函式複製已完成 migration 的空白記憶體資料庫，每個案例仍獨立建立種子資料和 TEMP 稽核觸發器。
- 外連判定共用重複的 job 取樣內容，分別保留每次時刻和順序，寫入前釋放讀取快取。TestPilot 的 `test-trial-sampler` 核對時窗、歸屬、揭露與 CLI。
- TestPilot 用 Massif 量測 512 個 job 的外連判定配置尖峰，逐一核對輸入、輸出及判定摘要。
- TestPilot 新增週期探索整組驗證，保留單一工具停滯時的進度及錯誤紀錄期限。
- TestPilot 的 WP14d r3 案例計入安裝模組新增的 PID 檔案測試，逐一要求 27 項通過、零失敗及 3 項預設忽略。
- 核對 snapshot 歷史時直接比對識別碼和內容摘要，省去逐筆重建識別碼字串。TestPilot 核對格式、損壞情境和錯誤順序。
- WP14d r4 的模擬 Docker 和管理命令依操作載入 Python 模組，保留七項升級與回退測試的實際程序啟動及輸出檢查。
- TestPilot 可在 Linux 取樣首次讀取及重讀 snapshot 的 CPU 使用情況，核對輸出並依函式名稱統計。
- K6 兩程序測試在重啟後核對 terminal 收取與工作目錄清理的先後，避免清理與測試讀回結果互相競爭。
- 安裝測試遇到剛建立但還沒寫入的 writer PID 檔案時，從同一個檔案再讀一次。第 25 秒重啟與完整 30 秒觀察的測試預設改用測試時鐘，另保留實等案例。
- 同一執行緒可讓最多四條連線各自重用已核對的 snapshot。開啟其他讀取連線時，仍逐條檢查交易、授權和資料變動。TestPilot 比較不同連線數下的重讀內容與成本。
- TestPilot 在 Linux 核對安裝時的程序身分，分列清查總耗時、CPU 時間和每筆 CPU 時間。
- TestPilot 以兩個獨立建置比對 SQLite 全域記憶體統計對單執行緒及平行測試的成本，並核對完整測試清單。
- 同一程序的記憶體測試資料庫共用已完成 migration 的空白範本，依序初始化，分開寫入。新增 TestPilot 併發比對與稽核檢查。
- 讓 drain、plan 審查及隔離暫停測試從已完成 migration 的空白資料庫分別開始，保留重啟後的原檔重開。
- TestPilot 可分開核對原版與候選版已通過的測試清單，檢查重複次數和忽略狀態。只在兩版一起實跑時比較耗時。
- 安裝時遇到跨頁的 Linux 鎖清單，即使連續兩次都找不到持有者也再次核對，避免其他程序同時釋放鎖而漏列。
- TestPilot 可記錄 JPV8 交錯派工的取得寫鎖、執行與提交耗時，核對各批寫入速率及原有 p99 判準。
- Core 取消檢查只保留未收取 job 的 claim 識別碼，保留完整的歷史驗證和跨 claim 錯誤順序。
- TestPilot 單獨執行 daemon 函式庫測試和逐項計時前，會先以 Cargo 的 test 設定建置同一候選版本的 thala-fake-harness。WP4a2 共用這個建置步驟。
- TestPilot 可量測每個測試執行檔的 CPU、耗時與峰值記憶體，核對完整 gate 的執行次數及清單。
- TestPilot 可逐筆記錄單執行緒 daemon 函式庫測試的完成間隔，保留原始輸出並核對通過與忽略數。
- 單獨執行已知的 root 測試清單時，TestPilot 只建置對應的 Cargo 目標。目錄權限驗證仍探索全部目標。
- Linux 上的新建測試 repo 合併寫入四個本地 Git 設定，TestPilot 與逐項設定的結果核對。
- 報表、試跑 gate 與 daemon 限流、判斷及取樣的測試從本版完成 migration 的空白資料庫建立獨立檔案，保留各自的 WAL、TEMP 稽核和實際讀寫。
- TestPilot 納入四項額度與模型觀測分批邊界測試，可在單核心及多核心核對。
- snapshot 重播量測逐筆核對觀測序號與識別碼，遇到逆序或無效資料沿用原查詢排序。TestPilot 同步核對四種讀取方式。
- TestPilot 新增試跑命令的 108 組輸出與啟動成本對照。
- 新增 TestPilot 案例 `test-installer-cuts`，可獨立量測 C9 依序驗證 17 個安裝中斷點的復原時間。
- RC 離線回歸以測試時鐘核對三個 job 的輪詢次數與並行時間。TestPilot 另提供實等對照和完整 RC 腳本測試。
- 關機測試時鐘限於單一測試執行緒，讓 WP14d 整合測試也能直接載入安裝模組。新增 TestPilot 案例 `test-wp14d-r3`。
- TestPilot 可用 Linux perf 核對離線故障回歸執行的程式，統計各程序名稱與次數。
- TestPilot 在唯讀副本核對 SQLite 頁面快取及檔案映射不同上限的查詢結果、時間和峰值記憶體。
- TestPilot 檢查唯讀連線在檔案缺失、獨占鎖、讀取成功與內容損壞時的行為，確認首次查詢前尚未載入 schema。
- TestPilot 逐段記錄監控的唯讀連線成本，比對 200 條連線初次與再次讀取的 facts 序號。
- 計算凍結與子 claim 摘要時減少一次 JSON 複製。同一次限流暫停判斷只驗證一次凍結名單，保留既有錯誤順序。
- 讀取試跑資料時直接解碼 SQLite 交付的列舉標籤和摘要字串，省去再次複製。TestPilot 限流對照依兩版實際介面決定是否需要複製事件。
- 暫停判斷和試行報表逐筆核對限流事件，僅保留推導冷卻狀態所需的時間。附錄逐筆累計，維持錯誤順序及同秒判斷。TestPilot 增加完整讀取的對照與回歸測試。
- 安裝時只保留指定檔案的鎖持有者。若未找到且系統鎖清單持續變動，有限次重讀以降低跨頁漏失。
  TestPilot 加入同時變更其他檔案鎖的實測。
- TestPilot 支援兩版 Linux 正式建置的符號比較，分開列出主機與 x86_64 的程式及唯讀資料差異。
- 派工與 git 操作會讀取並核對每筆 gate，只保留開啟中的紀錄。監控仍傳回完整歷史。TestPilot 增加錯誤次序與長記錄的記憶體對照。
- TestPilot 帳本查詢對照增加稀疏資料，逐一核對 15 種分布、12 種查詢的九欄內容和順序。
- 派工與結算直接借用帳本列中的文字，只有保留分錄時才複製，照常核對欄位與錯誤順序。
- 同一查詢讀取 job 時重用內容相同的短輸入，保留逐列的型別與 JSON 錯誤檢查。
- doctor 與 witness 逐列核對介入紀錄，以 worktree 首次出現的位置去重。Unix 分段寫入 doctor 報告，保留原子替換和擁有者權限。後續列損壞時仍保留從摘要取得的警告。
- 派工、試跑與收取結果直接核對 local gate 的完整名稱，省去比較用的字串。M3 原測試仍直接比對完整的 local gate 值。只有空分組的試跑用量不再建立索引。
- 驗收 evidence 時逐筆核對採信狀態，保留來源 job 完整結果與原有錯誤順序。
- doctor 讀取同一 job 的重複外連告警時共用內容，保留每筆記錄原本的查詢順序與歷史判定，按首次出現的位置去重。同步更新程序探針的 Cargo 鎖檔。
- X3 報表逐列核對 runtime instance，保留安裝前最後一筆與每個 job 第一次符合的重啟。TestPilot 新增長期重啟紀錄與欄位損壞對照。
- 報表附錄逐個 claim 共用 job 與結果，分開處理缺少的選模資料、登入失效和 gate 範圍。重用選模查詢的 SQL 敘述。
- 報表依樣式起始位元組密度選用逐字或分組掃描，保留跨區段的檢查、摘要和讀取錯誤。
- 以同一份小寫十六進位字元表讀寫摘要，維持 64 字元長度、大小寫與無效字元的判定。hex 僅供測試對照，同步更新程序探針的相依清單。
- 增加 TestPilot 監控 p95 案例，逐筆核對 800 條連線的首筆與第二筆狀態回覆。
- 監控服務讀取請求時省去行首與行尾的空格配置，保留字串內的空格、4 MiB 行長限制和原有錯誤處理。
- TestPilot 增加報表附錄、摘要文字、長篇 spec 與 plan、派送輸入、帳本查詢、worker 歷史和函式庫建置設定的八個案例。兩版各用暫存 checkout 量測 worker，保留產品與原有測試。
- 加入 TestPilot 的 job 輸入、重啟、watch、試跑用量、子 claim 帳本、代理、shadow 交易、JSON、排序和程序探針鎖檔案例，分開記錄 CPU 與經過時間。
- TestPilot 增加歷史測試清單、skill 排序、TEMP 稽核觸發器及 SQLite 預備陳述式量測。記錄步驟開始和結束時的 Git 狀態，拒絕彙整有未提交變更的量測。
- Linux 工作區將 10 個耗時較長的測試目標各自排入獨立批次，避免最後幾批才依序跑完。
- 以 TestPilot 比對 doctor 寫檔與 gate 歷史，核對輸出權限、寫入失敗和欄位解碼失敗的順序。
- Linux 測試提早分派耗時較長的目標，先安排離線腳本與跨程序等待，減少 JPV8 取樣時的磁碟競爭。保留同名目標去重和文件測試。
- 離線故障回歸並行執行各自建立資料庫的三個方法，保留每個方法內十個情境及所有斷言。模擬 Docker 指令只在需要時載入額外模組。
- 離線故障測試優先啟動需要逐一驗證多種情境的類別。TestPilot 可分開執行故障 gate 和 RC 回歸。
- TestPilot 在外部建置目錄內區分不同 checkout，避免平行測試沿用另一版本的 Cargo 產物。
- 以 TestPilot 核對 planner、子 claim、candidate 參照、finding、job result、介入紀錄、探針埠及檔案掃描，另在合成資料副本量測 snapshot 查詢。
- 加入 TestPilot 案例，核對 Core 重啟、plan 驗證、子 claim 授權、隔離證據和稽核簽收。報告列出同一個行程內比對的各項時間。
- 以 TestPilot 比對 gate 路徑、job 接受狀態、資料庫 migration 與編譯設定。報告另外核對 doctor 三組輸出，區分 CPU 和全程計時。
- 用 TestPilot 核對 job 與預留查詢、provider 退避、gate 輸出遮蔽、doctor 和歷史報表，並分開量測測試與正式建置的七檔大小。
- TestPilot 依實際測試目標和名稱核對預設忽略測試的額外執行結果，保留失敗與缺少紀錄的項目。
- 收取 job 時按順序核對 claim 與 API 的帳本，只保留相關預留和結算鍵的完整列，減少歷史紀錄占用的記憶體。
- R105-F6 持有真實 SQLite 寫鎖，核對停滯期限前一毫秒、滿 120 秒及解鎖後的派工與觀測，另以 TestPilot 實等對照。
- 關機未確認的移除測試核對 30 秒內的 300 次程序和 600 次服務探測，另跑系統時間對照。
- 六個替換安裝單元測試（含程序標記、正式替換及停用紀錄復原）逐次核對重啟觀察間隔及總時長。TestPilot 保留同一組實等和跨程序驗證。
- 自動還原測試準備好獨立資料庫後允許其他案例開始準備，維持兩個入口依序實等 30 秒。TestPilot 增加完整 release 測試。
- TestPilot 核對同版實等與快速測試的內容，分列命令和 Rust 測試的中位數、輪數及倍率。
- TestPilot 分開記錄 403 退避案例的啟動、回應、監控、claim 與期限核對，檢查三輪重試流程和四組監控 p95。
- GitHub 403 整合測試由 daemon 入口設定隔離的測試時鐘，在期限前一秒與到期當秒驗證排程，省去 180 秒等待，另保留 TestPilot 實等對照。
- TestPilot 的測試報告列出最久的 Rust 測試目標，區分建置在內的全程耗時和目標本身的執行時間。
- 重播 tick 的三組 ID 掃描共用查詢，每輪核對隔離表，空表時省去逐列查詢。
- 提供 TestPilot Core 1.0.0 與 SDK 2.0 的 thala plugin，保留核對過的來源以重建效能報告。涵蓋模型查詢、建置識別、dispatch 時限、用量核算、派工餘額、限流與連線名稱比對，從候選版執行 gate、CI 與隔離容器測試、核對行為並量測耗時、峰值記憶體和執行檔大小。加入依版本逐項比對測試清單、monitor 表格、訂閱、外連時窗與證據、審查順序、snapshot 編碼、SQLite 快取與連結設定的案例。共用建置目錄時隔離不同設定的量測程式連結。
- 多個 job 共用外連證據並平行計算判定，寫入前釋放用完的證據和索引，依原序輸出。Docker 探針依時窗核對 host 事件，只保留能涵蓋新事件時刻的樣本。外連報告依首次出現的順序保留不重複的行與 host 保護位址，省去反覆搜尋整份清單。外連判定的唯讀連線減少 SQLite 分頁快取。重播外連判定時逐筆核對歷史，僅保留本輪需要的可疑、揭露與阻擋紀錄。逐行核對用量原始檔，比對完整摘要並保留最後一次回報的判定，僅解析已確認的 Claude 用量欄位。草稿和定稿逐筆驗證外連資料，減少保留的重複紀錄。草稿以 job 和 attempt 配對各檢查點最後一筆隔離探針。Linux ARM64 單獨建置 domain 或 store 時也使用原有的摘要硬體加速。依待處理批數增開執行緒核對歷史 snapshot，重用計算摘要的緩衝區。逐筆驗證後，同批連續更新同一訂閱與模型的額度只回傳最後一筆。在同一條連線的讀取交易內重用已核對的觀測和原始探索紀錄。變更 SQLite 讀取授權或提交寫入後重新核對，仍依登入期限合併紀錄。額度和探索紀錄直接按鍵名順序寫入 JSON。逐列核對 job 歷史，派工與寫入驗證只保留所需的 job 和 attempt。讀取 job 與 budget 帳本時借用 SQLite 文字欄位。逐列讀取代理紀錄、判斷輸入與監控查詢結果。版本未變時重用同一輪無路由的判斷輸入查詢。重用已解碼的結案原因，首筆超過回覆上限時提早回報錯誤。監控查詢與 SQLite 投影共用同一種 JSON 解碼器。監控查詢只複製本頁保留的文字欄位，回覆超限時不再暫存整行。同一連線反覆寫入判斷紀錄、同一批寫入外連判定時重用 SQLite 預備陳述式。
- 在原查詢判斷隔離表是否為空，減少 runtime 觀測逐列查找的次數。
- 先核對 gate 實作與變更路徑的首筆資料，回報順序與目錄前綴判定不變。
- 驗證 spec 輸入時只計算一次內嵌 workflow 的識別值，並重用已取得的 claim。重複的 ID 仍取原順序的第一筆。
- 重用驗收標準、candidate 配對與 job 的索引，加快下一步推導、比較進度與 doctor 檢查。daemon 逐筆解碼歷史判定，合併 doctor 訊息時只比對原有項目，重用清單寫檔。單一價格列先核對模型，依用量欄位數直接計算各項乘積。用量計價依序比對價格與預留上限，反覆查找大量未排序的資料時才依鍵建立首筆參照的索引。budget 試算借用既有紀錄，遇到逆序才排序。分段讀取 Git 追蹤檔案、gate 產物與技能檔案，保留原有摘要及大小限制。
- 設定檔與安裝紀錄使用緩衝讀寫。Unix 上 daemon 探測 Core 鎖成功後立即解鎖，避免並行子程序延長鎖定時間。Linux 逐欄讀取程序狀態，省去查詢 procfs 檔案長度的開銷。Linux 監控連線、設有期限的 git 操作與帳號查詢在資料就緒時喚醒。短指令、gate、隔離探針、DNS 查詢與判斷請求的子程序結束時提早喚醒。GitHub 與安裝查詢在子程序結束且讀完兩條輸出管線後立即回傳，保留逾時與回收處理。探索工具時若只剩標準錯誤管線尚未關閉，改為等候通知。分段讀取判斷回覆，保留超限判定與連線狀態。 `thala-ctl m5 watch` 每輪只收集一次函式定義，建立紀錄時一併取得磁碟警示。每個指令仍有獨立的期限與暫存目錄。縮短外連擷取的狀態讀取及診斷過濾時間。
- 試跑就緒檢查與判斷狀態逐筆核對外連樣本和代理事件。派工與等待回覆時，核對 SQLite 的提交版本後再重用讀取結果。保存 plan 和判斷請求時，由同一份 JSON 計算摘要。重播 tick 時逐列驗證 snapshot 編號。
- 檢查 ship candidate 時重用父節點與相鄰衝突區段，遇到反覆跨區段查詢才建立索引。仍以第一個違規區段為準，不合併相鄰區段。
- 逐列核對 job 的預留與報表資料，依 claim 和 stage 計算重啟後未收取的 job。讀取 watch 取樣時只保留報表需要的欄位。隔離探測埠測試，先為測試副本啟用 WAL，再讓兩條連線並行派工。
- 派工逐筆核對歷史帳本與訂閱預留，推導冷卻、授權及子 claim 就緒狀態時減少整份資料的複製。試跑依包絡列合計 job 與對照樣本的用量，保留原有證據檢查和額度換算。授權還原後依序比對父子版本，減少掃描歷史決定。
- 報表定稿、安裝交接與退役分段核對檔案摘要，降低大型檔案的峰值記憶體用量。報表保留跨段檢查與讀取錯誤。
- 加入 JPV8 的 SQLite 同步、寫入鎖與暫存檔案系統對照，保留派送和寫入時限。
- plan 驗證重用 gate 的身分、版本與技能清單摘要，減少路徑比對。採用 plan、驗收 evidence 與執行 git 操作時，逐列核對資料，減少同時保留的歷史副本。
- 冷卻測試使用相同 Git 提交比對推導結果。容器的 PID 重用測試先對齊分配位置，減少因啟動程序數量不同而重建的次數。F-CT7 等待 Core 發布身分後才暫停。
- 推導下一步時重用 gate、candidate 和 evidence 的比對結果。派工在資料未變時只重讀該筆輸入和 provider 的呼叫。逐列驗證 shadow 匯出資料，減少重複配置，加快外送內容掃描，沿用原有字串與路徑邊界。
- 監控查詢在同一份 snapshot 中合併多個模型的 job 結果查找。若重複的模型清單已確定超過行長上限，省去逐份複製，保留原本的錯誤回覆和連線行為。
- 重用 provider 額度查詢的 SQL 預備陳述式，保留費用型別錯誤與兩個原有時間界線。
- 在同一份 SQLite snapshot 合併判斷結果的計數，取得 provider 名稱時省去呼叫排序。讀取退回理由與待答問題時減少複製。測試複製空白資料庫的初始資料頁，每條連線仍獨立安裝稽核觸發器。
- 縮小正式建置的 thala-domain 與 clap_builder，保留 SQLite 最佳化和錯誤處理。
- CLI 選中子命令後才建立巢狀參數。`status` 和 `inspect` 逐列核對資料，訂閱連線提早釋放請求。判斷輸入只排序逾期項目，讀取 release 歷史時減少複製。同步程序探針與工作區鎖定的 store 相依項目。
- 對帳按預留編號彙整，逐筆計算同時執行的 job 數。模型表現統計先選定每個 stage 的首筆審查再讀取內容，退役盤點一次彙整仍有效的 ship ref。按子 claim 順序分批讀取 budget 與帳本。僅在測試組態開啟排序驗證用的記憶體資料庫。
- 監控分批核對待答問題與回答結果。推導下一步時沿用候選清單、按 job 的嘗試次數彙整重試，保留授權與選模順序。判斷派工逐一路由選取最早的輸入，在 SQLite 寫鎖外編碼及複製回傳資料。
- `doctor` 逐筆核對 job 結果，保留原有的診斷順序。檢查 plan 時減少重複解碼，派工共用計數查詢，讀取 claim 定義及寫入判斷結果時減少大型 JSON 的複製。
- 推導下一步時重用審查結果、candidate ref 與子 claim 的查找結果。報表配對 job 時優先核對已收錄的 job，保留同分順序與認證視窗限制。加快簽收比對、skill 目錄掃描與模擬外連記錄讀取。模擬工具寫完首筆記錄後才建立硬連結，讓監控測試能立即讀取。
- 加入離線 gh 的輸出、讀取錯誤與百萬筆呼叫記錄對照。
- 加快 gate 失敗記錄讀取、外連事件歸屬、執行中與待派工 job 的核對。逐筆讀取限流事件與審查結果，減少派工和模型報表的暫存。
- 共用子 claim 產出追溯的進度，加快 job、stage 和目前 candidate 的查找。合併重疊的同名連線證據，保留同一時刻的不同名稱。
- 減少派工時複製帳本、讀取 merge queue 及核對審查 evidence 的成本，並縮小外連樣本的查找範圍。多筆審查指向同一筆 candidate 時重用內容摘要，保留逐筆驗證、診斷順序與時鐘倒退時的判定。
- 驗證 plan 和建立 job 時重用 skill 查找結果，減少複製整份清單，保留重複項目與舊 digest 的處理順序。
- 新增 TestPilot 連結器對照，記錄七個執行檔的相依套件、版本需求、大小與執行成本。
- 縮小 release 與測試執行檔。Linux 的測試 gate 依目標種類分配預設的測試執行緒，保留明確指定的執行緒數。Linux 平行執行獨立 gate、測試目標與離線測試類別，保留失敗回報。部分長時間等待預設改用測試時鐘，實等案例另由 TestPilot 執行。離線測試按可用 CPU 數平行執行，模擬指令只載入所需的 Python 標準函式庫。測試清單逐檔解析，重用原始碼與比對結果。隔離平行測試的執行檔、監聽連線和暫存 HOME，補齊容器及 root 案例的權限與交付步驟。映像建置測試共用 Docker 模擬，核對兩個建置階段的來源樹。容器測試依就緒紀錄和執行路徑辨識 daemon。映像升級測試在 worktree 交付後執行嚴格檢查。量測及重建測試除錯符號的方法見 `docs/performance.md`。
- 記錄 M6 出關整併的事後審查結論。
- 工作區測試等其他批次全部結束才單獨執行 github_refresh，避免同時執行的測試影響監控延遲的比較。

### Fixed

- 修正 Windows 上長時間執行的子程序可能繼承工具探測的管線，使探測等到 10 秒時限並查不到版本。
- 修正 fault gate 測試的假 docker 在並行 fork 時偶發無法執行。
- 修正週期探測耗時超過間隔時，重新排入的 harness 阻礙本輪完成紀錄。

## [0.0.2] - 2026-12-25

M6 出關版。PATCH 版號對應一個功能批次完成；dogfood 的人工介入率沒有重新量測，因此仍在 0.1 之前。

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

### Added

- 新增受管 Local 的 root Docker API 探測身分選擇與單輪探測函式。
- 新增唯讀 image 契約核對函式，並限制舊版 previous_image 例外。
- 新增 Local 未啟動事故清理，程序終止限於部署 cgroup。
- 新增 Local 未啟動隔離事故的 root 清理與租約釋放測試。
- 新增直接部署回收的程序分類與身分核對準備函式，使用 pidfd 固定程序身分後送訊號。
- 新增 Linux 部署 NSS 與安裝紀錄盤點函式。
- 新增容器對映與程序的專屬性盤點函式。
- 新增可注入掛載清單的檔案擁有者盤點，辨識離線儲存與不完整掃描。
- 新增 thala-ctl 同 UID 直接部署後端的共用分派、設定與操作簽收介面。
- 新增直接部署的 ctl.env 產生與一致性檢查工具。
- 新增直接部署 runtime 匯出、驗證與切換共用介面。
- 新增 release 收斂狀態唯讀輪詢，供直接與容器部署共用。
- 以功能為主的架構文件（`docs/architecture/`）：一張架構總覽（每個節點寫「功能＋一句作用說明」）與 11 個功能頁（工作受理、規劃與下一步決策、agent 選擇與派工、job 執行與隔離、審查與 gates、合併與出貨、owner 介入、量測與試跑（評測選用）、容器營運、狀態與稽核、外部整合），由 architecture-fact-layer skill 與 Archify 3.3.5 產生，事實釘在 main 的 `4316f601`。附重建與檢查工具 `tools/architecture_*.py`、文件檢查測試 `tests/test_architecture_docs.py`，CI 新增 `python` job（先抓取釘選 revision 再執行 `tests/` 的 pytest，滿足 R-19）。
- 新增到期授權查詢與還原交易。
- 新增真實 job 認證失敗狀態的純函式與 doctor 顯示。
- 可以用 `thala submit --revise-authorization` 加上暫時授權（帶 `expiry`）；到期後 Core 自動還原。新送件不可帶到期條件；store 寫入前檢查還原目標、`with_parent` 與期限，不符以退出碼 3 拒絕。新增還原前後的 Core 切點與對應測試，說明見 `docs/scheduling-policy.md` 的「暫時授權」。
- 新增依事實序號查詢每日調度彙整的資料投影。
- 新增純函式 `ready_reselect_reason` 與 `ReadyReselectReason`：以 store 序號比較預留序號與策略啟用／授權修訂序號，判定 current Ready job 是否需要重選（授權優先）。
- 新增可單獨測試的策略候選資格與額度計算，保持既有選模路徑不變。
- 新增調度候選排序純函式與預留額度投影。
- 新增調度策略選模資料契約與資格判斷。
- 新增 monitor 與 status 的訂閱週額度檢視，區分未知與過期觀測。
- 新增 reselect_ready_job：預留後策略或授權改變的 Ready job，在同一個交易內釋放舊預留並派出後繼（或只釋放並記錄 SelectionWaiting），重送冪等；Core 對帳改走此入口，begin_launch 系列在策略或授權已變動時拒絕取得啟動資格。
- 新增 M6 調度策略版本與事件的 append-only schema 及 witness 基線。
- 新增調度策略版本、事件與啟用紀錄的 domain 契約及驗證。
- 新增調度策略版本保存、啟用與讀取。
- 新增調度事件交易寫入、讀取與歸屬驗證。
- agy 免費額度：盤點時執行 `agy -p /usage --output-format json`（上限 10 秒，間隔 300 秒），把 gemini 與 claude／gpt 兩組額度轉成額度觀測並依模型寫入快照；任何失敗都只是未知，不影響盤點與派工。
- 訂閱週額度的 `source`：agy 由週與 5 小時視窗的觀測時間推得，分不出來時為 `null`。
- 新增 Copilot 免費額度回應解析及啟用容器設定的固定端點宣告，並加入額度合併與保存；既有安裝要在 daemon.json 的 copilot 表 commands 手動加上 free_quota，盤點時查詢並套用至模型。
- 新增 Cortex 停用 adapter 的設定、停用與還原介面。
- 新增 cortex 停用主機操作介面與程序、副本身分資料。
- 新增 cortex 停用操作的記憶體 journal，保留首次記錄的原狀與完成結果。
- 新增 cortex 入口停用與恢復的 journal 執行編排。
- 新增 cortex 停用驗證的主機事實蒐集，並沿用既有判定。
- 新增 cortex 停用清冊驗證、純函式計畫與恢復計畫。
- 新增 cortex Git 清理清單、觀察判定與刪除順序契約。
- 新增 Git ref 觀察及以舊 OID 條件刪除的 adapter 基礎介面。
- 新增 Git worktree、clone 狀態與可達性的觀察介面。
- 新增 ref、worktree metadata 與 clone 目錄各自的缺席驗證結果。
- 新增 `thala-installer rehearse --legacy cortex --config <path>` 唯讀演練：只觀察並輸出一行 JSON 報告（authority、writers、disable、removal、git、retire 與 blocking），不取鎖、不簽核、不寫狀態；同時修正 Cortex 匯入探測，避免產生 Python bytecode cache。
- 新增 cortex 移除計畫的純函式基礎，記錄項目識別、順序、錨點及停用權限恢復資訊。
- 新增 installer 替換 journal 的綁定、簽核、逐項紀錄與部分刪除續跑轉移。
- 新增與正式 image 同 source tree 的 replacement installer 專用產物匯出與 digest 核對。
- 新增停用路徑的固定清冊範圍檢查，供移除執行器在變更前使用。
- 新增 cortex 移除操作的記憶體 journal，區分恢復權限與刪除的紀錄。
- 新增移除前 Git 已追蹤檔查詢及逐項缺席檢查。
- 新增僅處理 ref 的 Git 清單前置判定與記錄。
- 新增 Git ref 已完成操作續跑與重建拒絕測試。
- 新增 Cortex 正式替換綁定的計算與測試，支援注入主機識別及有效 UID。
- 新增 Cortex 凍結設定的原始位元組摘要載入與回歸測試。
- 新增 cortex 正式替換凍結設定的序列化結構，並拒絕未知欄位。
- 新增 Cortex 正式替換的系統 port 組裝，並驗證建構時不執行主機操作。
- 新增 cortex 替換的檔案 journal port，保留停用、Git 與移除操作紀錄。
- 新增 replacement journal 轉接層，持久化停用、清冊刪除與 git 操作的逐項紀錄。
- 新增 intake close 命令，讓交接時可冪等地停止新送件。
- 新增唯讀退役盤點，提供資料庫與 Git refs 的交接資訊。
- 新增舊環境退役的 Docker 操作介面與 consumer 切換。
- 新增可續跑的舊環境退役編排與保存物讀回 journal。
- 新增舊 Thala 退役計畫、保存與讀回判定，以及不可回頭階段閘門。
- 新增 installer smoke 提交內容固定檔案與 digest 驗證，支援同 UID 授權。
- 新增直接部署主機 preflight，檢查執行環境與 Docker API 授權。
- 新增正式映像的直接部署 runtime 匯出與原子切換，驗證映像身分、契約及 vendor 完整性。
- 新增直接部署 user unit 的產生、主機檢查與原子安裝。
- 新增受管 Local Docker API 週期探測與 doctor 函式。
- 新增 M6 migration SQL 約束、witness 與不可改寫觸發器的測試。
- 新增錨定 socket 刪除與清冊目錄預檢刪除操作。
- 新增 `replacement-install` 建置旗標，讓專用 installer 產物包含正式 cortex 替換流程，同時保留 release 與 test-support 的既有行為。
- 新增 Cortex 交接演練的隔離檔案與 Git 測試資料。
- 新增退役保存所需的備份目錄與主機 git 設定欄位。
- 新增交接證據核對與唯讀 marker 查詢。
- 新增 cortex 凍結設定的選填 post_install 預期值、judge_post_install 比較函式、InstallTargetPort 的安裝後驗證接點（DirectTargetRecord 實作）與 rehearse 的 post_install 區段（dogfood-b1-e1expect-r2）。
- 新增 `thala admin post-install-facts`，唯讀回報安裝後 gate、並行度與物件權限。
- 新增容器 monitor consumer 可寫掛載，並驗證主機目錄建立及 symlink 防護。
- 新增 Cortex 固定清冊的唯讀凍結命令。
- `ApproveGateChange` 回答 Approve 現在會被接受，以既有的 `BlockedResolved` 持久化成帶綁定（claim、spec 版本、source candidate、gate id 與 pin identity）的核准；重送同一回答不重複寫入，Reject 不變。不改 migration 與 schema。
- 第 15 步（正式安裝）在 smoke_done 落盤後核對交接條件並寫入 `handoff-marker.json`：不可覆蓋的原子建立、journal 記錄檔案 sha256、兩個故障點續跑不重寫；任何條件不符停在第 15 步（診斷以「交接條件：」開頭）。
- `InstallTargetPort::handoff_artifact` 與 `DirectTargetRecord` 實作：由 `<runtimes>/current` 或 `THALA_IMAGE` 取得 image／binary digest（只讀）。
- run、`--dry-run` 與未開始刪除的 resume 在取得 state 鎖與任何 legacy 操作之前先核對交接證據，缺項即拒絕。
- 新增選填的 job_task_limit 設定，限制租用 UID 的 job 行程與執行緒數。
- 新增 Local builder UID 租約端到端測試，涵蓋隔離、物件與回收。
- 新增 Local 回收的 root 測試，驗證程序與共享資源清除後才釋放租約。
- 新增共用週額度門檻 `quota_reservation_gate`（thala-domain）：預留後剩餘 = R - S - Q、預留後用量 = 100 - 預留後剩餘，允許條件為預留後剩餘 >= 10 且 G 未設定或預留後用量 < G；以寬整數計算、不用飽和減法，拒絕原因保留 R、S、Q、G 原始數值。週額度 unknown 時不做任何數值比較（含 G），維持可用並在 trace 標示 `quota_unknown` 與「本次未評估數值守門線」。
- 新增 cortex live writer 只讀偵測（鎖以 `/proc/locks` 比對、程序命令列、systemd 單元）與 `scan_legacy_roots`，把 d1scan／d1effects 結果與 writer 組成 `LegacyScanRecord`；任一來源無法確認即整體回傳錯誤（M6 D1-2）。
- 兩個唯讀 CLI：`thala decision-queue` 與 `thala next-step --claim <CLAIM>`，輸出既有 monitor view 的 JSON；經 `thala-ctl exec` 呼叫時屬唯讀命令（issue 62 的一部分）。
- monitor 的下一步 view 新增結構化的 `blocked_reasons` 與 `waiting_conditions`（值來自 Core 同一次推導，沒有時省略）。monitor 協定版本由 2 提高為 3，舊版本的請求會收到 ProtocolMismatch；release 的 monitor_wire 同步提高為 3，舊 daemon 不能熱切換到新 release（issue 63 的第一部分）。
- 新增 M6 WP-B-INT 端到端測試 m6_scheduling_e2e：一張 claim 在同一個 Core 程序內走完守門線排除、agy 週額度用盡改派、未啟動時切換策略重選、執行中切換策略不受影響與收取，並核對選模紀錄與查詢命令；另驗證首選訂閱的格數已滿時同一個 tick 改派另一個訂閱。只新增測試，不改產品程式。
- 新增版本化調度策略資料（`thala_domain::scheduling`、`config/scheduling.json`）：模型能力、角色最低 tier（planner≥tier3、builder≥tier1、reviewer 嚴格高於 builder）、三個 profile、訂閱守門線與並行規則；可解析、確定性 digest、非法資料拒絕。策略啟用後才影響選模（M6 WP-B0）。
- 新增受管 Local Docker API 探測函式。
- 新增依模型彙整 job 推進、gate 首次通過與審查發現的唯讀統計。
- 新增 monitor consumer 設定及入口路徑、群組與平台驗證，保留既有設定相容性。
- 新增獨立的唯讀 consumer monitor 端點服務與權限驗證。
- 新增 monitor consumer 設定產生旗標，支援明確指定端點與群組。
- 新增 monitor 最近結案查詢，支援依結案時間與序號分頁及回覆大小限制。
- 新增唯讀 monitor 資料表查詢與分頁，並保護 volume_set_key。
- 新增 planner 輸出診斷資料表與路徑格式限制。
- 新增 `thala scheduling validate|show|history|apply`：調度策略的驗證（含與 harness_tables、capability_tiers 的交叉驗證）、查詢目前啟用與歷史、以預期啟用序號切換策略；更新 `docs/scheduling-policy.md` 的現行行為與操作步驟。
- 新增 `thala scheduling deactivate`：策略啟用後可停用並回到沒有策略的行為，不必還原資料庫備份。新增狀態序號（啟用與停用事件中最大的序號），`show` 輸出 `state_seq`；`apply` 的預期序號改與狀態序號比較。並更正 `docs/scheduling-policy.md` 新增模型步驟 4 的授權修訂說明。
- 新增 Linux 啟動專屬性盤點入口，檢查設定 ID 與部署擁有根。
- 新增給主 agent（orchestrator）用的 thala-orchestrator skill（docs/skills/thala-orchestrator）：監看狀態、推進決策、核准前檢查與整合、owner 簽核清單、故障排除與問題回報（M6 A7；owner 2026-12-16 Q29 核准由主 agent 直接提交）。
- 新增直接部署 runtime 升級，使用條件式 Drain 重開保護派工狀態。
- 新增 WP-E1 handoff marker 設計，定義交接證據、安裝後驗證、續跑與查詢。

### Changed

- 修訂 M6 直接部署設計 r4，記錄同 UID 正式部署與 owner 2026-12-16 裁決。
- thala-init 可由環境變數 THALA_RUN_DIR 與 THALA_DAEMON_BIN 指定 run 目錄與 daemon 執行檔；THALA_RUN_DIR 有非空值時一併轉發給 daemon。未注入時行為不變。
- 判斷服務的金鑰路徑改由 `credential_cache_dir` 推導；root 擁有者檢查改依有效 UID（root 時任何快取目錄都驗）；外洩掃描的路徑前綴涵蓋設定中的各根目錄。容器預設行為不變。
- `paths.program_root`（Thala 程式根目錄）新增為設定欄位：產生器由 `--program-prefix` 推導（`<prefix>/thala`），serde 預設 `/opt/thala`，舊設定檔缺欄照常載入；本次不改任何使用端（A2-2 後續由 A2-3 改接）。
- builtin release 的 releases 目錄、builtin-release 與 thala-core 來源改由設定推導（`paths.release_root`、`<program_root>/builtin-release`、`<program_root>/bin/thala-core`），三個使用處共用 `builtin_paths`；builtin manifest 讀不到、格式錯誤或與 Core 自報不符時拒絕，錯誤訊息含 manifest 路徑與原因。種入時機與條件不變，容器預設值不變。
- 正式直接部署可透過同 UID 設定產生器的 `--managed-release` 啟用 builtin release。
- 隔離探針（thala-isolation-probe）的正式路徑改由 `paths.program_root` 推導（`<program_root>/bin/thala-isolation-probe`），預設 `/opt/thala` 時與原路徑相同；執行前驗證身分（一般檔案、非符號連結、root 擁有、群組與其他人不可寫），不符即拒絕執行並留 doctor 紀錄。
- Local 部署以 root 執行且設定 persona_uids 時，若缺少 core_uid，於初始化前拒絕啟動。
- 合作式併行上限（#32、A3-13(a)）：agent job 環境於兩種部署固定 `CARGO_BUILD_JOBS=8`、`RUST_TEST_THREADS=8`（不被 launch.env 覆寫）；可信 CargoTest gate 的 `-j`／`--test-threads` 缺少時補 8、顯式 1～8 保留、超過 8 於驗證時拒絕。
- 保證：未覆寫時 Cargo 編譯工作與 libtest 測試工作各最多 8。不保證：agent 刻意以參數或子命令環境覆寫、同 job 並行多個命令、rustc 內部執行緒與跨 job 總負載，也不保證時序測試不再失敗。
- thala-daemon 新增無 I/O 的 `deployment` 模組（A3-2a）：輸入候選 UID 範圍與五類盤點結果，判定專屬、碰撞或專屬性未證明。
- 設定產生器（`docker/generate-default-config.py`）新增同 UID 模式 `--same-uid-root S` 與 `--same-uid-run R`（須同時給出、皆為絕對路徑，且不可與 `--codex-acceptance` 併用）：輸出 `deployment=local`、明列的憑證來源／快取與 claim 路徑、空 UID 配置、`same_uid_execution_enabled=true`、不含判斷 provider，`load_config` 可直接載入且不觸發 Local 預設路徑改寫；無旗標輸出不變。
- feat(daemon): 判斷服務（judgment）與判斷代理（judgment-proxy）的 UID 改由 `DaemonConfig` 的 `judgment_uid`、`judgment_proxy_uid` 提供，不再寫死 23013／23014。設定缺欄位時：Container 採容器值（行為不變）；Local 以 root 執行會明確失敗並指出缺少的欄位；Local 非 root 沿用本程序 UID。預設設定產生器從 `docker/uids.env` 產生這兩個欄位。外連樣本的服務帳號歸因改用設定中的 discovery／forge／release-probe／judgment／judgment-proxy UID 集合，不再用固定範圍 23010～23014。另把 `m6_a2_scan_prefixes_cover_configured_roots` 限定在 unix 執行。
- 租約 Local job 使用逐 attempt Git 物件目錄與暫存目錄，並向 builder 提供 repack 提示。
- 受管 Local 同 UID 模式在同步憑證前拒絕含 jev 的來源，避免判斷金鑰交付 job。
- daemon：Container 部署在 UID 隔離條件不成立時，即使 `same_uid_execution_enabled=true` 也拒絕啟動，不退為同 UID；Local 與隔離成立的行為不變（A3-3）。
- 判斷服務：未設定任何 judgment provider 時，doctor 新增「判斷服務停用」說明（沿用 `JudgmentProviderDegraded`）。
- 測試：新增以產生器同 UID 模式設定、非 root 啟動 daemon 的整合測試（憑證來源為空、判斷服務停用、無同 UID 授權不派工）。
- daemon 的 build-info 新增 schema 契約，回報可讀寫範圍與正式 migration 目標。
- 受管 Local UID 啟動時拒絕權限非 0600 的既有 state DB，不修改資料庫或 sidecar。
- 受管 Local 的週期 Docker API 探測與 doctor 已接線，探測失敗時停止派工，測試目標沿用啟動設定。
- 受管 Local 不論 Core UID 設定皆檢查 Docker API 探測新鮮度。
- 受管 Local 的非 root daemon 啟動前檢查 Docker API，並以隔離目標驗證。
- UID 隔離的 Local job 與 CargoTest gate 關閉 Cargo incremental 和 debug；同 UID Local 保留原設定。
- UID 隔離的 Local gate 若宣告需要 forge 憑證，現在會與容器模式一樣拒絕啟動。
- 租約隔離的 Local candidate-test 使用獨立 HOME 與暫存目錄，並為 Claude job 啟用所需權限模式。
- 受租約隔離的 Local Codex job 現在會物化受管設定與認證連結。
- 容器建置由即將封裝的 daemon build-info 產生契約 label。
- 建置後核對 image 的 label、daemon 資訊與 builtin manifest，通過後才套用 tag。
- 補齊升級與回退測試的假 docker build-info，讓後續 image 契約核對使用一致的 label 與 binary 資訊。
- 升級 image 前核對 label 與 daemon 自報契約，拒絕不一致或缺少契約的目標。
- 回退 image 前核對 binary 與 label 契約，並保留既有舊版 previous_image 例外。
- 受管 Local UID 啟動時驗證 Git 中繼資料並補建 worktrees 佔位，保留共用 objects 原狀。
- 受管 Local UID 啟動時驗證 state 與 backups 權限，拒絕不符的既有路徑。
- Local job 的租約套用與收取判定改以 attempt 的持久租約列為準，並保留無租約 Local 的既有行為。
- 啟用 Local UID 分離且 UID 池非空時的租約判斷。
- Local UID 租約模式與容器共用隔離事故全域停派判斷，並在外連白名單紀錄失敗時記錄事故。
- 補上 Local UID 租約隔離事故停派、授權重查與 owner 裁決的整合測試。
- Local tick 會清理已裁決的未啟動隔離事故，並在清理完成後釋放 UID 租約。
- 以 root 準備 worktree 時保護共用 Git objects，並預建私有 refs。
- Local 租約在程序清除及收取後執行工作區清理、憑證撤銷與釋放；清理未完成時保留租約。
- Local 租約回收先檢查身分、部署 cgroup 與外部程序，條件不符時保留租約並回報 doctor。
- Local UID 租約在程序樹退出並等待 grace 後，核對部署內程序身分再傳送 SIGKILL；程序歸零後標記 processes_cleared，清理完成前保留租約。
- 從 daemon 的 schema 契約取得 builtin release migration 目標，並驗證 Core 相容性。
- 受管 Local 以 root 啟動時先檢查設定 UID 的專屬性，碰撞或無法證明時寫入 doctor 並拒絕啟動。
- 明確區分安裝與啟動時的 UID 範圍盤點，並記錄排除掛載點的 doctor 輸出。
- 支援以升級前備份還原容器 image，並等待舊 release 收斂。
- 補充 image 還原式退回與整套重裝的操作、資料損失及簽核指引。
- 在 debug 建置中最佳化 sha2，避免 aarch64 的 SHA-256 過慢導致 managed release 測試逾時（issue #114）。
- 授權新增到期欄位。
- 修訂授權遭拒時印出原因並以退出碼 3 結束。
- 真實工作發生認證失敗時，保留 Codex 與 Claude 的登入失效狀態，直到憑證變更或 daemon 重啟。
- 授權到期自動還原不再取消執行中的工作：取消判定改看預留時凍結的版本、其後最近一次明確修訂與父 claim 的明確修訂（新增 `authorization_revisions` 事實）；還原後 owner 明確撤銷仍會取消。
- 授權到期還原：啟動中（launch pending）的 job 不再因自動還原被取代，Core 以預留時凍結的授權版本重新推導，綁定相同就保留；綁定真的改變時仍取代。
- 授權已到期而尚未還原時不啟動 job（`launch_recheck_for` 與 `begin_launch` 皆拒絕）；有還原紀錄時 `begin_launch` 另核對模型名單。
- 有啟用排程策略時，已預留的 Ready job 凍結選模：額度低於守門線或預留下限、滿格或縮格不再造成改選（5 小時視窗用盡、登入失效，或 provider 冷卻而有其他候選時仍會改選），預留後策略啟用或授權修訂才重選並取代；keep_pending 的 job 畫面沿用已提交的選模紀錄（b0freezewire）。
- daemon 可載入並驗證調度策略，並計算角色與 adapter 支援宣告的候選交集。
- 策略啟用時在選模 trace 記錄策略版本及候選排除原因。
- 啟用排程策略時依 tier、到期與同級規則排序候選，並記錄排序依據。
- 策略啟用時記錄 API 最後選用及無法使用的原因。
- 派工交易新增 `dispatch_job_prepared`：在同一交易內核對 Core 推導時的策略啟用序號與授權序號，過期回 `CapacityFull`＋`PreparationStale` 且不寫入；`DispatchReportRecord` 以 `DispatchRefusalKind` 區分 CapacityFull 的拒絕原因；domain 新增 `dispatch_capacity_shortfall`。既有派工函式簽章不變，未啟用策略時行為不變。
- 退回後的修復沿用產生 candidate 的模型：單元 gate、審查、整合 gate 失敗，或衝突解法被審查退回時，被退回的是 candidate，產生它的 job 本身已完成，所以原因被當成 Initial，選模沒有任何限制；有、沒有啟用策略都會換成授權在前或剩餘額度較多的另一個模型。現在 producer 把原因標為指向原 job 的 SemanticRepair（整合 gate 仍是 IntegrationRepair），原模型能用就沿用。
- 原模型不能用（未授權、owner 停用、tier 或策略不允許、adapter 不支援、停派、pi 沒有 API 授權或預算、週額度過低或用盡、低於預留下限、到守門線、5 小時用盡、登入失效或 CLI 不存在）時改派，記為 Reassign 並排除原模型，每日彙整才會計入；原模型滿格或限流不算，照既有等待。改派後已預留的 job 在原模型恢復後仍沿用；它自己變成不能用，或策略、授權在預留後改變時才重選。
- Core 在原模型的 provider 冷卻時等待（Waiting），不再把它當成 5 小時用盡而改派；冷卻結束後仍派原模型。`reassign_excluded_model` 只在最近一次失敗是 Reassign 時才回模型，改派的 job 逾時後不再排除錯的模型。
- 改派失敗納入各 stage 的授權重試次數，跨模型累計。
- 等待與受阻類失敗維持原有處理，達上限時交由主 agent 判斷。
- 補足 sizing 過大時子 claim 宣告與引用的純判定，沿用既有拆分回答。
- 啟用調度策略時，每訂閱並行上限依額度觀測的分級格數縮小（Core 與派工交易共用同一 domain 函式，只縮小不放大，不影響既有預留）；訂閱或 provider 滿格時選模改派其他有空格的合格訂閱，全部滿格則等待 AgentCapacity、不進 API。沒有啟用策略時行為不變。
- 新增純函式 `concurrency_slots`，依剩餘額度與額度到期時間比對 `concurrency_rules`（第一個符合者生效，未知值沿用固定值）；`SelectionReasonKind` 新增五個容量類原因。
- 容器驗收依受測版本自報的 schema 目標檢查初始化結果。
- 無法讀取版本自報時，容器驗收改檢查資料庫內的連續版本與一致性。
- M5 fault gate／trial 的 `align_capability_tiers` 改為直接採用 fixture 凍結的 tier_set，不再依賴 image 預設 tier 表（預設表已改由 scheduling.json 推導），並新增回歸測試。
- config/scheduling.json 換成 owner 2026-12-07 核定的 owner-2026-12-07-r1；設定產生器的預設 capability_tiers 改由它的 models 推導（新增 `--scheduling-policy`，image 內隨附 scheduling.json），不再寫死 tier 名單；`--measurement-input` 覆寫行為不變。
- 免費額度的有效期改用設定的 `weekly_quota_ttl_secs`（原寫死 21600）；查詢外部命令時不再持有快取鎖；curl 名稱集中為 `QUOTA_CURL_TOOL`。
- 既有安裝要在 `daemon.json` 的 agy 表手動加上 `free_quota`（值為 `["/usage"]`）才會查詢；退回舊版前先移除該宣告，否則舊版會拒絕整張表。出貨表與設定產生器不改。
- planner plan 採納失敗保留 job 與解析、驗證、採納分類，並維持既有錯誤文字。
- 測試 fixture：m5_v8 ship conflict 測試在執行期沒有 `CARGO` 時改用編譯期的 `env!("CARGO")`，讓它在 CargoTest gate（直接執行測試執行檔、環境清空）下通過；不改產品行為（issue #99）。
- ClaimStatusView 與 DerivedViewRecord 新增 repo、workflow_identity、workflow_kind、target_branch、issue、parent、root（additive、optional），monitor status 可讀到；協定版本維持 3（issue #62 N1）。
- feat(daemon): 新增 `installer::cortex_effects` 只讀掃描，列出 cortex coordinator 與 control 目錄中所有未收斂的外部效果（control request、交付 journal、交易檔、暫存殘留、額度預留、job spec、commit-spool 的 .part），無法讀取或格式損壞時回傳錯誤而非空清單。
- 補強 Git clone 刪除前再次判定的變動測試。
- 隔離 Git 物件目錄環境變數，並補充 prunable worktree 與獨立 clone 的觀察測試。
- 補上 ref 在凍結後變動時，混合清單不得移除 worktree 登記的測試。
- 補充 Git 清理混合清單測試，確認僅移除指定 ref 與 prunable 登記。
- Git 清理支援核對並移除指定的 prunable worktree 登記。
- 擴充 cortex 盤點格式，保護指定路徑與容器根目錄，並支援 socket、空目錄及停止時消失的項目。
- cortex 掃描支援以 run 與 retire-delivered 證據雜湊綁定 owner 裁決，並回報已套用及未使用的綁定。
- 補充 cortex 移除缺席驗證對斷裂 symlink 本身的測試。
- installer 新增 `cortex_inventory`（M6 D1-1）：cortex 固定盤點與清單契約的格式與驗證；缺歸屬或使用者處置證據、共用父目錄、未展開項目一律拒絕，未知路徑／schema／不可讀 authority 不得省略，入口須有阻斷方式、適用身分與驗證方法。只做驗證，不刪除任何東西。
- 修訂 WP-D1 r7：對齊 gb10 同 UID 交接、查證狀態與 Q37 簽核粒度。
- 允許經清冊授權的檔案在 writer 停止後接受同裝置的 rename 重寫，並於預演標示。
- 掃描 Cortex authority 時核對預期不存在的根，並拒絕未知狀態。
- 補齊 installer 錨定觀察、空目錄及身分核對檔案刪除操作。
- 補強 cortex 停用與恢復測試，驗證意圖、操作、觀察和結果的順序，以及意圖記錄失敗時不執行操作。
- 補充 cortex user unit 觀察的 MainPID。
- 實作 Linux cortex 停用主機操作，核對程序身分並以受限根目錄管理副本權限。
- 內容檢查逐層拒絕符號連結，避免讀取被替換的路徑。
- 修訂 WP-D1 r8 第一部分，記錄 gb10 authority、Q27 裁決與停用清冊。
- 補完 gb10 cortex 汰換清單與交接接線，保留另一台主機的既有盤點及契約。
- 補充正式替換的 resume 與 abort 在綁定欄位改變時拒絕的測試。
- 支援 installer 依 legacy 類型驗證設定與 fixture 路徑參數。
- test-support 的 installer 支援以正式綁定與 cortex adapter 執行替換；fixture 身分僅用於 fixture。
- 正式替換 recover 保留既有項目與簽核時，停用尚未支援的 removal 續跑旗標。
- installer（test-support 建置）：正式 run 在刪除已開始後續跑，改為從「確認入口停用」續做第 10 步，不再重跑停用、停止與掃描；Git 目錄刪到一半的身分（device、inode、子項目清單）持久化於 journal，續跑時不對半刪目錄執行 git；dispatch_cortex 於取得 state 鎖前先核對 state 路徑與綁定。
- 正式 installer host 加入綁定、簽核與 journal 項目保留。
- 讓 Cortex authority 掃描套用固定清單中的 owner 裁決，並拒絕未套用的綁定。
- 直接部署安裝與 smoke 提交的摘要寫入 journal，並在恢復時核對。
- 直接部署支援共用 Drain 判定、停止後確認 cgroup 清空與重新啟動。
- 直接部署依目標狀態判定首次安裝或續接，拒絕不明 installer-run，並記錄與驗證 DB 身分、關閉送件及 claim 集合。
- 直接部署支援 health、logs、doctor、reload 與 init-reset，使用 user systemd 與 journal。
- 直接部署新增原子升級紀錄的讀寫與封存介面。
- 同 UID 直接部署補齊 Rust 工具鏈執行檔，並固定 user unit 的 umask 為 0022。
- 直接部署支援 seed-repo，並停用共用 Git 物件的自動維護。
- 直接部署的 smoke 完成判定會拒絕資料庫中的其他 claim。
- 直接部署的 sync-creds 與 sync-skills 使用 daemon 設定的目的地，並防止交付 jev 判斷金鑰及憑證來源重疊。
- 直接部署 installer 驗證設定與部署身分，並提交同 UID smoke。
- 直接部署新增 up，支援已安裝的 user unit、健康等待與 volume key 驗證。
- 直接部署首次啟動時準備 runtime、資料目錄與 user unit。
- 直接部署支援讀取本機 volume marker，並以指定 runtime 還原備份。
- 派工交易依啟用調度策略檢查訂閱週用量守門線。
- 受管 Local 同 UID 的 Docker API 風險經 owner 接受後，doctor 顯示已接受並允許 strict 通過。
- `DaemonConfig` 新增 `managed_release`（預設 false，為 false 時不序列化）與唯一判定函式 `seeds_builtin_release()`（Container 恆真、Local 依欄位）；資料庫初始化改用它決定是否種入 builtin 並寫入 release 紀錄。Local 種入時擁有者依模式（UID 隔離為 (0, 0)、同 UID 為執行 UID 且唯讀），完成標記沿用 state_dir marker。
- 受管 Local 部署共用專用憑證來源布局、快取同步與撤銷輪詢。
- 同 UID 的受管 Local 現在會在 Docker API 週期探測逾期時回報 health 不健康。
- daemon build-info 提供協定版本，並新增 image 契約 label 產生與核對工具。
- 支援依建置主機架構建立原生 Docker image，並將 arm64 apt 來源固定至 Ubuntu snapshot。
- 真實 job 認證失敗時，依記憶體內的憑證版本判定登入恢復。
- agy、copilot 的登入失敗持續停用至憑證內容更新或 daemon 重啟。收窄 agy 與 copilot 的登入失敗 marker；既有安裝的 daemon.json 不會自動更新，須手動移除 agy 的 403 並將 copilot 的「disabled by the owner」和「blocked: non-interactive」改為 config_invalid。
- 測試：新增 D3 額度解析驗收測試（claude／codex fixture 原值、codex 缺欄位、有效期反例二），不改產品程式。
- 補充 sizing 子 claim 宣告缺口的主 agent 說明與 planner 修訂提示，保留上一版風險。
- store 測試的最新 schema 版本改由 migration 清單推導，並固定 0006 專屬測試的範圍。
- daemon 測試的 schema 版本隨 migration 清單推導，並在 M3 降版夾具清除後續 migration 建立的表與觸發器。
- Core 每個 tick 的 worktree 分支清理改用 `load_claim_facts`，不再為每個 claim 載入 runtime 資源（能力與 quota snapshot）；清理行為不變，tick 耗時明顯下降。
- 限制全部 status 回傳的已結案 claim 數量，並保留指定 claim 查詢。
- DecisionQueue 只列未結案 claim 的詢問，不再列出已結案 claim 殘留的 questions。
- monitor status 新增直接取自 claims 的可選結案資訊與結案時間，涵蓋 done、reject 和 cancel。
- 清冊刪除共用同層父目錄描述符，避免大量檔案耗盡描述符額度。
- 將舊系統 adapter 的入口停用與恢復方法改名，並明確記錄逐入口驗證語意。
- installer 根目錄操作新增以檔案描述元核對身分的權限查詢與設定。
- 測試：Cortex 交接演練新增第 9 步停止後 abort、只停止含 marker 程序的交付替身，以及第 10 步故障續跑情境；後者因 recover 重驗 probe_surfaces 對已刪除 program copy 回 ENOENT 暫標 ignore，等待主控裁決。
- 補強退役保存物與讀回續跑的自動化驗證。
- 正式 Cortex 交接設定納入舊 Thala 退役參數與讀回樣本數。
- 退役不可回頭階段之前，abort 可依紀錄恢復舊環境。
- 受管 Local 同 UID 模式的 doctor 顯示 owner 已接受的隔離差異。
- Drain 閘門記錄開啟序號，並支援依序號安全重開。
- fix(daemon): launch 前的 UID 租約套用遇到 fork 回 EAGAIN（主機暫時無法建立行程）時，不再記 `lease_unsafe` 隔離事故；改為本輪不再啟動新 job、留一筆 doctor（含 job、attempt、EAGAIN 與呼叫點），租約保留，下一輪重做租約套用，不消耗 retry_limit。重做仍失敗（含 UID 有存活程序）照舊記事故。新增 `platform::unix::is_process_creation_unavailable` 判定函式（只認 errno EAGAIN），供探針點沿用。
- 補充 monitor consumer 部署、權限、查詢與恢復的操作文件。
- 凍結時將 Git 清冊路徑展開為消費端可直接使用的路徑。
- 退役時建立隔離的資料庫、Git bundle 與容器設定保存物。
- 安裝第 14 步併入安裝後驗證（存活確認、doctor、預期值比較、重啟恰一次與重啟後再驗），journal 新增選填的 post_install 進度，凍結設定缺少或無效 post_install 時於取得 state 鎖前拒絕 run／dry-run／resume。
- fix(daemon): 主機暫時無法建立行程或執行緒（EAGAIN）時，agent 結束時的 AgentExited 探針不再記成隔離事故；該租約本輪暫緩並留一筆 doctor，同一輪其他租約照常回收，下一個 tick 重跑探針（owner 2026-12-07 裁決 #96）。外洩、殘留、拒收與其他錯誤仍 fail-closed。`ProbeError::Spawn` 只代表建立行程／執行緒，`try_wait` 失敗改為 `ProbeError::Wait`；順帶修正 eagainlease 測試的 Windows 編譯錯誤。
- 推導讀取 gate 變更核准（`BlockedResolved` 綁定）：綁定相符時不再詢問 ApproveGateChange，該 gate 既有的已接受證據視為有效；綁定任一項不同則照舊詢問（issue #31 第二部分）。
- 合併完成後的結案推導只認 plan 已釘選的 gate，合併後才進入受管分支的新 ship-required gate 或新 revision 不再使 plan 失效（dogfood-b1-gatecloseout）。
- integration gate 升為 revision 4：以 `--skip` 略過九項耗時測試；新增 ship-required 的 `integration-slow` gate（revision 1）專跑這些測試，兩個 gate 可並行；新增 `m6_gate_split` 防漏測試，確認被略過的測試都由 integration-slow 執行。
- 新安裝的預設 gate 逾時調整為 7200 秒，與 owner 簽核一致。
- CargoTest gate 依套件 manifest 設定工作目錄與 Cargo 執行期環境，並使用 build script 的 OUT_DIR 與 rustc-env；rustup proxy 透過 rustc sysroot 找到實際 cargo，非 proxy 則使用設定路徑。已知差異：不補 CARGO_PKG_*、LD_LIBRARY_PATH、RUSTUP_*、RUST_RECURSION_COUNT、SSL_CERT_*。
- 以真實 cargo 驗證 CargoTest gate 的套件目錄與執行期環境等價；已知例外為 CARGO_PKG_*、LD_LIBRARY_PATH、RUSTUP_*、RUST_RECURSION_COUNT 與 SSL_CERT_*。
- 出貨 harness 表補上正式環境已核准的模型與啟動參數：claude 加 `claude-opus-5-5` 與 `--disallowedTools`、codex 加 `gpt-6.1-terra`／`gpt-6.1-sol`、copilot 加 `mai-code-2` 與 `--reasoning-effort max`；tier 不變。
- fix(domain): integration gate 失敗後的 IntegrationRepair builder，其 expected_build 改為 source candidate 的樹（僅 stage inputs 含 ShipCandidate 且無衝突時才用合併樹，與 worktree temp_ref 共用同一判斷），target 前進時修復成果不再被判成 history_only（#110）。
- `scripts/jev-complexity.py` 只從明確交付的 `TYPESAFE_API_KEY` 取得金鑰；未交付時明確失敗（exit 2），不再讀 cortex 環境檔，也不輸出金鑰（M6 D1-11）。新增離線測試。
- 終態收取通知新增可選的 job 參照，供 monitor 消費者識別對應的 job 與 attempt。
- test(daemon): CI linux 工作以 `THALA_TEST_SKIP_WALL_CLOCK=1` 略過 F-JPV8 的牆鐘兩段（tick 視窗、dispatch p99）並印一行說明；預設與其他執行方式仍完整嚴格執行，門檻不變。
- 持有未釋放租約的 Local job 改由 root daemon 提供 harvest worktree 摘要，避免 Core 因權限不足拒收成果。
- Local 部署在 UID 隔離不足時，拒絕 root 以同 UID 模式啟動 daemon。
- Local 部署共用執行目錄中的儲存故障檔，並將有效目錄傳給 Core。
- Local UID 租約授權採用交易內取得的身分；正式建置維持既有行為。
- 設定產生器新增 `--root-prefix`／`--program-prefix`，部署路徑（paths、repo_dir、PATH、RUSTUP_HOME、cargo／rustc／node）改由前綴推導；容器預設輸出逐欄不變（m6 A2-1）。
- builder 已預留、尚未啟動的 job 不再因自己的預留被取代：選模要求「較高 tier 的 reviewer 仍有額度」時，原本會把該 builder 自己的預留（預設 5%）算進 reviewer 的額度，builder 與 reviewer 同屬一個訂閱且週剩餘接近預留下限（無策略約 15～17%，另一張 claim 也預留時約 20～22%）時，builder 因「無更高 tier 的可用 reviewer」被排除並取代，預留釋放後又派回同一個模型，每分鐘可產生十幾個被取代的 attempt。修正後這項檢查不計入本 claim 在同一個 stage 已預留的 Ready job 自己的預留，與該 stage 自己的額度判斷一致；其他 claim、同 claim 其他 stage 與執行中 job 的預留照舊計入，還沒有預留時的選模結果不變。
- 退回後改派並已預留的 job，在改派模型自己的額度掉到預留下限或守門線以下、原模型恢復時，沿用既有的凍結判定保留，不再改指回原模型而取代已預留或啟動中的 job。
- 測試：新增 `m6_scheduling_race`，在啟用策略的檔案資料庫上以兩條連線驗證派工、準備過期、啟動、重選的排程競爭（左先、右先、同時出發）；並修正三處偶發失敗的既有測試（ETXTBSY 計數、wrapper Alive 等待、fake harness 的 stdin 擷取檔改以 rename 寫出）。
- 選模（`fallback_trace_with_demand`，`fallback_trace` 為不帶需求的相容入口）與交易預留（`subscription_reservation_check`，write.rs 呼叫；`subscription_reservation_ok` 為相容入口）都呼叫它；S 依訂閱身分彙總、每個開放預留只計一次，可先投影釋放指定舊 JobRef。`next_step` 的主要選模（`decide_availability` 呼叫處）與其 trace 重建改走 `decide_availability_with_quota_gate`，使 `fallback_trace` 與推導保持一致，並依 stage persona 帶入預留比例 Q：`ResourceFacts.reservation_quota_pct`（新增，可缺；daemon 載入 facts 時填入 `DaemonConfig.quota_reservation_pct`，與 write.rs 交易預留同一來源），缺項才退回 `default_reservation_quota_pct`（planner 2、builder 5、reviewer 3）。設定值不同於預設時（例如 builder=25、R=30）選模與交易預留都拒絕，有測試 `configured_reservation_quota_is_the_single_source_for_selection`，因此 R=20、S=6、builder Q=5 時選模與交易預留都拒絕該訂閱。`FallbackTrace` 新增 `quota_gate_notes`（可缺）。
- 既有測試期望變更：
  - `thala-domain/tests/m4_domain_types.rs` `subscription_reservation_reports_slot_and_weekly_quota_limits`：改前 `Err(QuotaReservedBelowThreshold { subscription })`；改後 `Err(QuotaRefused { subscription, refusal })`（refusal 帶 R=15、S=3、Q=3、預留後剩餘 9）。理由：拒絕原因須保留原始數值；是否拒絕的結果不變。
  - `thala-domain/tests/m4_domain_types.rs` `fallback_trace_treats_missing_snapshots_as_available_and_waiting_as_a_stop` 末段（R=15、同訂閱開放預留 S=10、Q=0）：改前 `selected == Some(codex)` 且 `!entered_api`；改後 `selected == Some(pi)` 且 `entered_api`。理由：預留後剩餘 5% 低於 10%，交易預留會拒絕該訂閱，選模不應再選中它（本張修正的不一致）。
  - `thala-store/src/write.rs` `weekly_threshold_refusal_names_subscription_remaining_threshold_and_times`：只改錯誤值的建構（同上新變體），斷言不變。
  - `thala-domain/tests/invalidation_matrix.rs` `s12_4_freshness_class_correctness_requires_recheck`：週額度輸入改前 12、改後 16（快照變數 `quota_12` 改名 `quota_16`），其餘斷言不變。理由：選模現在扣除 builder Q=5，12% 預留後剩 7% 低於 10%，該訂閱會被排除；16% 仍可用，保留「可用→不可用」的測試意圖。
  - 型別命名改為符合 naming lint 的後綴：`QuotaDemandFacts`、`QuotaRefusalReason`、`QuotaGateOutcome`；上列測試中出現的舊名同步更名，斷言不變。
  - 其餘測試檔因 `FallbackTrace` 新增欄位，僅在 struct 字面值補 `quota_gate_notes: Vec::new()`，斷言不變。
- 既有測試 `f_pi6_fallback_trace_selected_matches_next_step_derivation` 改變：改前以 `fallback_trace`（Q=0）對照推導；改後以 `fallback_trace_with_demand` 帶入與推導相同 persona 的 Q。理由：推導依 persona 帶入 Q，Q=0 時在 R-S 落於 [10,10+Q) 會與推導分歧，造成間歇失敗。
  - `m5_chd12_allowed.json` 已登記該 proptest 條目。
- 新增 cortex 未決工作只讀掃描器（`installer::cortex_scan`，M6 D1-2）：讀 coordinator 的 jobs.json 與 evidence，依工作身分投影 done／reject／未決（附原因碼與依據），並計算 active attempt；不把 pending effects 與 live writer 當成零。
- 文件補記（只加文字，不改程式行為）：`docs/m6-spec.md` 升為 r19，併入 owner 2026-12-23 裁決 Q41、Q44、Q45 與 Q53、Q54 的例外，新增 §4.5 現行行為補記；`docs/m6-design/wp-b0-dynamic-scheduling.md` 新增 §13 實作與設計的差異；`docs/scheduling-policy.md` 改記策略數字的核定範圍，並新增「新的 harness」的步驟。
- `thala-usage` 固定副本的 SKILL.md 補記同 UID 模式採信 `ship_required` gate 證據的條件，canonical-skills.json 的 digest 與 source_version 同步更新。
- 舊 changelog 片段刪除已不符現況的敘述（store 拒收到期授權、各項已接線的說明、策略數字的舊說明等）。
- CI（GitHub Actions 計費，owner 12-04）：`Tests` 的 feature 分支只由 pull_request 觸發，push 只留給 main，同一次推送不再跑兩份；Windows job 只在 main 或 PR 帶 `ci:windows` label 時執行（PR 中途加 label 會只補跑 Windows）；linux 工作在 test-support 失敗後只繼續 root-mode 與兩個 cargo tree 檢查，crash points 的 release 建置、mingw 下載與 Windows 交叉檢查只在前面全部成功時執行；mingw 下載移到 Windows 交叉檢查前。`scripts/tests/check_linux_test_workflow.py` 改為檢查新的條件。
- preflight 新增 `tests-test-support`（`cargo test -p thala-daemon --features test-support --no-fail-fast`），本機推送前就會執行 CI linux 的 test-support 測試；root-mode 與 Windows 仍只在 CI 執行。
- ship candidate 的 integration gate 啟用 `thala-daemon/test-support` 測試（gate revision 2→3）；root-mode 與 Windows 測試仍由 GitHub CI 補驗。
- CI：主機的 root-mode uid tests 步驟排除容器契約測試（`m4_wp8::`），這批測試由 container 工作在 image 內完整執行並核對數量。
- planner 的 plan 標記規模過大（sizing_not_green）而授權沒有子 claim 的拆分額度時，先詢問主 agent：自行拆分並撤回，或回答 approve 繼續原 plan；不再直接派出 plan review 與 build（issue 82 的第一部分）。
- 修訂 M6 gb10 交接盤點及非 root 同 UID 直接部署規格。
- 測試：新增收取提交後的切點 `core_harvest_after_commit`（`CrashPoint::CoreHarvestAfterCommit`），只在 test-support 建置有作用，正式建置行為不變；`m6_scheduling_recovery` 新增收取交易前後中止的恢復測試，並移除遺留的除錯輸出。
- 新增 `docs/m6-scheduling-acceptance.md`：登記動態調度（X10）D1～D10、WP-B-INT 與設計第 2～17 張驗收對應的測試。
- 啟用策略時，啟動途中的 job 不再因輪替、格數、守門線或策略切換被取代。
- `CLAUDE.md`「本 repo 定位」加入設計原則 DRY、KISS、YAGNI（owner 2026-12-05）：先沿用既有的工具與規則、先拿掉問題的來源再考慮加機制、只做目前範圍需要的；審查意見建議新增機制前要說明不加的代價。
- `docs/m6-spec.md`：M6 實作規格 r16（定稿）。包含工作線 G（成果整合與回 main：出關才開 PR、整合分支只放 Thala 的成果、本機驗證沿用既有工具），以及 owner 2026-12-05 對十三項待裁決事項的裁決。
- `docs/m6-design/`：M6 三份設計先行的定稿——直接部署（WP-A0）、動態調度（WP-B0）、汰換 cortex 與安裝（WP-D1）。各經 astra 四到六輪對抗審查，並併入 owner 2026-12-05 的裁決；之後拆成 claim 時以這三份為依據。
- 補上 M6 正式 migration 的升級、備份還原、版本相容與失敗回滾測試。
- 測試：補 C9-R1 真實 adapter 情境、copilot 腳本改用 `write_executable_without_write_fd`、C8 與 release 測試的穩定性修正、容器測試改用 manifest 的 monitor_wire 協定版本。
- 修訂 M6 規格，記錄 gb10 同 UID 直接部署與 owner 12-16 裁決。
- 調整 M6 交接簽核規則，明確區分 owner 簽核與主 agent 自動執行的範圍。
- 受管 Local 的 agent 手動刷新改由 daemon 使用認證快取執行，避免 CLI 寫入錯誤的登入狀態。
- 受管 Local job 與 CargoTest gate 使用程式根目錄的 cargo-vendor 離線執行，缺少或無法讀取時拒絕啟動。
- 受管 Local 的 Core 啟動與初始化使用 current release，並依 UID 隔離模式切換身分。
- 受管 Local 執行 release 啟動、相容性檢查與 Core 協定準備，並僅於容器清理 probe。
- 受管 Local release 依執行模式檢查擁有者與還原檔案，並以 Core 身分量測。
- 受管 Local 使用 UID 隔離時，拒絕所有租約 UID 池皆為空的設定。
- 受管 Local UID 啟動時拒絕缺少 volume-set.json 的既有資料庫。
- 受管同 UID 直接部署的 Claude job 依 owner Q51 使用非互動權限，並保留授權與隔離檢查。
- 設定 consumer 端點時啟動唯讀 monitor，並在 daemon 關閉時一併停止。
- Monitor runtime 狀態新增可選 DB 身分摘要，並記錄 consumer 的 cursor 恢復契約。
- monitor 的 job inspect 新增選用結果入庫時間，並說明其與啟動時間的差異。
- 修復租約程序結束後的 attempt object 群組與權限，並停用 job 的自動維護。
- 保護 attempt object 根目錄，避免 job 刪除預建的 fan-out 目錄。
- planner 輸出無效時，doctor 與重試 prompt 顯示最新 attempt 的淨化欄位路徑。
- Core 特殊 view 加入結構化 projection_errors，並對齊 planner 與父 claim 級聯失敗的受阻診斷。
- 啟動時處理待辦的明確 image 採用，並驗證 Local 還原後重新採用舊 release。
- test：cortex_inventory 測試改用不在 /home 之下的合成前綴，避免 R-21 結構性規則命中；m6_a2_path_derivation 測試檔加上 `#![cfg(unix)]`（#103、#102）。
- 改派的 Ready job 預留後曾被誤認為前次模型，導致反覆取代；現在排除造成本次改派的失敗 attempt 模型。
- 直接部署新增 rollback-runtime，還原升級前備份並保留 Drain 歸屬。
- installer：`rooted` helper 改由 `installer.rs` 直接宣告（不再掛在 fixture 之下），新增只刪除 symlink 本身的 `unlink_symlink`（D1-4a）；一般讀寫與遞迴刪除仍拒絕 symlink。
- 將 runtime-base 的來源版本中繼資料移至套件安裝之後，讓跨 commit 建置可沿用 apt 與 Node 下載快取。
- 同 UID 設定停用主機連線取樣，並允許 owner 明確確認 Docker API 的 root 等效權限。
- 受管的同 UID 直接部署採信 `ship_required` gate 的證據（owner 2026-12-23 Q53）：先前這類證據一律 `accepted=false`，直接部署無法合併任何需要 hygiene／integration gate 的 claim。未受管 Local 與開發、測試用的同 UID 執行維持不採信；隔離等級仍記為 `same_uid_opt_in`，doctor 列為 owner 已接受的差異。
- 共用 claude 與 codex 同訂閱模型的最新額度觀測，並保留各模型獨立限流狀態。
- 測試：`s11_12_copilot_prompt_never_in_argv` 與 `wrapper_relocatable` 寫出可執行腳本時改由 `/bin/sh` 寫入，測試行程不持有寫入描述元，消除偶發 ETXTBSY（#101）；`m6_jev_complexity_key` 加上 `#[cfg(unix)]`（#102）。僅測試變更。
- fix(store): `load_claim_facts` 的 `load_latest_snapshots` 改為每個 kind 只讀取並解析最後會被採用的那一列（走 `snapshots_kind_seq` 索引），成本不再隨 snapshot 總數成長；選中的列仍經 `load_snapshot` 驗證 id 與 digest（#105）。
- 測試：`m5_tier_selection` 的 `s16_tier_trace_recorded_in_selection_trace` 與 `s16_copilot_outage_does_not_record_intervention` 偶發失敗。原因：夾具預放的 Ready job 綁授權清單第一個 codex 模型（不是 tier 規則會選的模型），負載高時 Core 啟動工作先於推導啟動它，造成沒有 candidate 或 contract_violation，之後選模沿用同一模型被排除。作法：adopt 計畫後、啟動 daemon 前以 `supersede_ready_job` 取代該 job，讓第一次建置由 Core 派工。
- 升級容器 image 後，等待 release 維護結束再重開 Drain，逾時時提供手動重試指令。
- harness wrapper（agy、copilot、pi）改從自身實際位置定位同一產物內的真 CLI 與 Node，不再依賴固定的 `/opt/harness`、`/opt/node`；預設位置不存在或放著另一版本時仍使用自己這一版（A3-9b）。新增 `wrapper_relocatable` 回歸測試。

### Fixed

- 修正受管 Local 還原時略過懸空 sidecar 符號連結的問題，並補強 release 權限回歸測試。
- 修正受管 Local 啟動時從完整的憑證快取世代複製至 job HOME。
- 修正 root 受管 Local 以 release_probe_uid 探測 Docker Unix socket，並在啟動與週期檢查套用結果。
- 修正 Local UID 租約的 CargoTest 測試執行檔繼承 attempt Git object 環境，確保測試 fixture 各自隔離。
- 修正持有 UID 租約的 Local CargoTest 執行期間回收已收養的殭屍程序。
- 修正 Local UID runtime 目錄擁有者，並補充 candidate-test 私有 daemon 與 Codex 設定檔的 root 測試。
- 修正 Local 租約啟用時的準備擁有者、skill 與憑證交付流程。
- 修正已觸發 automount 的可見掛載判定，避免誤報遮蔽或離線。
- 修正 direct up bootstrap 新建 S 中間層目錄時的權限，保護全新安裝的目錄名稱。
- 修正 agy 巢狀錯誤事件分類，並從已記錄的 stderr 額度訊息保存週重置時間。
- 現象：agy 表宣告 `free_quota` 後，每次盤點都記錄「免費額度查詢失敗：agy 結束碼 Some(78)」，agy 週額度一直未知。
- 原因：出貨的 `agy` 是 wrapper，提示必須由 stdin 交付；免費用量查詢（`-p /usage --output-format json`）沒有提示內容，被以 78 擋下。既有測試的假 agy 沒有經過 wrapper，測不出來。
- 修正：wrapper 對這一組完整參數（四個，內容與順序皆須相符）直接轉給 `agy-real`，其他沒有提示的呼叫仍以 78 拒絕；新增測試以 `include_str!` 載入出貨 wrapper 驗證。
- Core 的等待收集判斷（`derive_core_step_with_gate`）改為適用所有 persona：同一 stage 的 current job 處於 `Launched` 或 `Terminal { collected: false }` 時，不再建立新的 attempt，改為等待結果收集後再依實際結果推導下一步。先前只限 planner 與 plan review，build／review 會在前一個 attempt 結果收集前重複派工（#111）。
- 有啟用策略時，沒有後繼的重選（`reselect_ready_job`）也會核對準備時的策略與授權序號；Core 載入 facts 後策略或授權再次變更時，該輪放棄並於下一輪以新 facts 重新推導，不再釋放預留，也不再記錄由未推導過的策略產生的 `selection_waiting`。
- 授權修訂後，下列五處改依最新版本判定：必要 skill 的模型過濾、訂閱並行上限的模型名單、子 claim doctor 告警、planner 骨架與 prompt 的 git 操作與風險審查設定，以及 facts 載入時的 workspace 容量與受阻詢問期限。
- 修正 Codex token 刷新失敗與 Claude 401 的認證失敗分類，避免同模型重試。
- codex job 以非 0 結束且 `turn.failed` 回報「You've hit your usage limit」時，由程式判為週額度或 5 小時額度用盡（或單一模型不可用）並改派其他模型；重置時間依該 job 的 rollout 求得時差後換算寫入額度觀測。既有安裝不必修改 `daemon.json`，但要升級 runtime，只更換 Core 不會生效。
- 修正啟用排程策略時 reviewer 保留的資格、派工開關與額度守門線判斷。
- 修正多個 API 候選時逐一檢查策略資格並保留排除原因。
- 原本：planner（Initial）、整合修復、衝突解決、衝突審查，以及 plan 審查退回後的 planner，原因固定，選模不看最新失敗，所以 ModelUnavailable 時一直派同一個模型直到 RetryExhausted，語意失敗後也不保證沿用原模型；`Capacity` 對應到等待，不計重試，stderr 出現 capacity unavailable（claude、codex、agy）或 overloaded_error（pi）時會無上限地再派同一個模型。
- 現在：選模改用 `model_selection_reason`，依最新 attempt 的失敗為 Reassign 或 SemanticRepair 選模（producer 的 reason 與輸入不變）；`reassign_excluded_model` 在沒有其他授權模型能接該 stage 時不排除失敗的模型；`FailureClass::Capacity` 改為 Reassign，計入重試上限，pi 的 overloaded_error 也會改派；其他訂閱都滿格時由既有的容量判斷等待。
- 修正 daemon、volume adopt 與 T0 工具的 schema 範圍，使其跟隨已註冊的 migration。
- 修正 Copilot 429 逾時測試在高負載下的啟動時間競爭。
- 修正 Cortex 停止期限檢查，並補齊 gb10 副本匯入探測。
- 修正 clone head 可達來源判定，排除清單內待刪的主 repo ref。
- 修正 Cortex Git 清理執行器的 clone 事實判定、刪除前複查與續跑。
- 修正 Git 清理觀察：強制檢查未追蹤檔，並使用實際保留的 ref 判斷 clone 可達性。
- 修正 Git 清理子程序的環境隔離，符合 daemon 環境變數存取規則。
- 修正 Git 清理命令繼承環境變數時可能操作錯誤 repo，並以隔離子程序驗證。
- 修正 Git ref 查詢接受 revision expression 的問題，改以完整 ref 名稱精確查詢。
- 修正 Git 清理測試夾具對外部物件目錄環境變數的隔離。
- 修正 Git 可達性檢查對待刪 ref 的排除方式，避免誤判唯一可達的提交。
- 修正 Git 清理拒絕 symbolic ref，避免條件刪除跟隨至清單外目標。
- 修正移除前的 Git 已追蹤檔查詢，將清冊路徑視為字面路徑。
- 修正 D1 舊 Thala 退役文件的兩段式順序、保存物保留條件與卡片對照。
- cortex 掃描：abandon 證據改依 cortex 實際格式檢查（`authority_digest` 等於 run 的 `source_revision`，檔名為整份內容的 canonical 雜湊），真實證據不再被判為無效。
- `scan_legacy_roots`：已套用 owner 裁決且 phase 為 `merged` 的 `delivery_not_done` 效果不計入 `pending_effects`，改記入 `LegacyScanRecord.settled_by_ruling` 並輸出於 rehearse 報告。
- 修正 Cortex 清冊項目刪除後的 writer 重啟判斷與 systemd unit 缺席處理。
- 修正 Cortex Git ref 清冊缺席驗證，並驗證混合 Git 與一般清冊的移除順序。
- 修正 Cortex 清理後的 worktree 路徑缺席驗證，並補上清冊不一致時停止的測試。
- 修正正式替換 recover 保留先前 journal 項目與簽核。
- 修正 Cortex 交接復原時已移除的 program copy 與 not-found user unit 停用判定。
- 修正第 10 步故障續跑演練的 run 關聯斷言，並啟用該測試。
- 現象：GitHub 的 linux 檢查固定失敗 3 項（m6_a4_direct_observe 的 doctor_and_signals、m6_a4_direct_sync 的 skills_generations_and_invalid_root 與 credentials_and_jev），輸出「REFUSED host 磁碟低於門檻」。
- 原因：direct 夾具的假 findmnt 一律回 `/`，thala-ctl 再用真的 df 量主機根目錄，預設門檻 100 GiB；剩餘空間少的執行機器會被拒絕，空間多的主機測不出來。
- 修正：夾具 `Fixture::command` 設定 `THALA_TEST_FREE_BYTES`，與其他腳本測試一致；低於門檻的拒絕行為仍由 disk_guard_and_receipts 以 1 覆寫後驗證。
- 修正直接部署設定的 shell 字面值驗證，並補強安裝與 smoke 命令測試。
- docker/Dockerfile 內嵌的 builtin release 腳本 `monitor_wire` 改為 3，與 `MONITOR_WIRE` 一致（issue #104），正式 image 得以建置。
- `m5_dockerfile_lint` 的假 Core 改由 `DAEMON_PROTOCOL`／`MONITOR_WIRE` 產生，並新增腳本字面值與 Rust 常數的同步斷言；`wp4a2-regressions.py` 的假 Core 同步為 3。
- 修正 `release_seed` 單元測試 `s17c_2_...` 的假 Core 自報 `monitor_wire` 由 2 改為 3，與 Dockerfile 腳本及 `MONITOR_WIRE` 一致；同步更新 F-CHD12 該筆條目的 `after_tokens`。
- 修正換版後 doctor worktree 掃描暫時失敗時的原因顯示與限時重試。
- 修正 sizing 過大時漏引子 claim 的 plan 修訂與採納阻擋。
- 修正 admin check-config：檢查 harness 派工設定，拒絕無效的啟用表並警告停用表。
- 修正清冊刪除預檢保留過多目錄描述符，並新增低上限多目錄回歸測試。
- 修正 Cortex user 單元篩選與 timer 缺少 MainPID 的處理，並統一演練與交接的 writer 重啟判定。
- 修正退役時 Docker inspect 明確指定容器類型，避免誤認同名物件。
- 修正 Cortex 停用已移除的 wants 連結在清理與續跑時的 journal 核對。
- 修正 direct down 測試的停止期限，避免成功情境因跨秒而提早逾期。
- 修正直接部署匯出唯讀映像目錄時，延後還原目錄權限並保留檔案及連結。
- 修正預設設定產生器接受 OWNER/REPO 格式的 repo ID。
- 修正直接部署交接：user unit 與 thala-ctl 的 PATH 補上 harness/bin、node/bin、rust/cargo/bin，與預設設定產生器的順序一致；內建 smoke 授權增加較高 tier 的模型以滿足 reviewer_above_builder；seed-repo 把來源每個分支建立為同名本機分支，使 main 不是 HEAD 時 smoke claim 仍有目標分支。
- 修正容器 Docker API 探測的 DNS 重試與啟動逾時訊息，保留 DNS 逾時阻擋。
- 修正 daemon 測試夾具在 claim 授權與 Ready job 帳本寫入期間暴露不完整資料。
- 修正待啟動 job 的訂閱額度推導，避免重複計入自身預留。
- 修正 cortex 交接第 10 步中斷後無法續跑：刪除 journal 已有意圖時，停用副本改以「身分相符且權限為 000 或恢復值（有 RestoreMode 意圖）」判定仍受控，不再做匯入探測。
- 修正升級後重開維護等待測試對整秒邊界的依賴。
- 修正 daemon schema 範圍測試依 store 已註冊 migration 判定上限，涵蓋測試支援 feature 的依賴統一。
- 修正 monitor socket 測試使用相對資料庫路徑而在工作目錄留下維護鎖。
- 修正：gate 變更核准在重用 lineage 祖先證據時，改以目前驗收 subject 的 candidate 查詢，父核准不再放行子 candidate。
- 修正 installer 的 c9 測試寫出假 ctl 時可能因並行 fork 而遇到 ETXTBSY。
- 修正 installer 測試並行執行假命令時可能發生的 ETXTBSY。
- 修正 Local 事故 attempt 持有租約時，重啟補封存並清除 launch 中登記。
- 修正 Local job 放棄 launch 時，依未釋放租約撤銷憑證並保護封存目錄。
- 修正持有租約的 Local job 身分驗證與輔助群組清除，清除失敗時拒絕啟動。
- 修正 Local UID 租約的憑證授予與撤銷，依持久紀錄處理重試。
- 修正 Local UID 隔離 builder 的量測，使用並驗證逐 attempt object context。
- 修正：`next_available_model`（主模型被跳過後的退路選模）與 `m5_builder_currently_available`／`m5_reviewer_model_available` 改用 `decide_availability_with_quota_gate`（含既有預留與該 persona 的 Q），不再選中交易預留會拒絕的同訂閱模型；新增測試 `b4_fallback_quota_gate_tests`（未修改既有斷言）。
- planner 的 plan 有格式錯誤（例如 tasks[] 缺 done、未知欄位、型別錯誤）時，在收取當下判為輸出無效並在授權的重試上限內重新規劃，claim 不再永久停在「plan 採納失敗」；重試用盡時訊息標明是 planner 輸出無效。升級前已因此受阻的 claim 以取消後重送處理（issue 80 第二部分的前半）。
- CI：root-mode uid tests 步驟從同一次建置取出 `thala-isolation-probe`，安裝到 `/opt/thala/bin/thala-isolation-probe`（root:root 0555），對應產品寫死的探針路徑；先前在 GitHub runner 上因找不到探針而失敗。產品程式與容器內路徑不變；新增 `ci_root_probe_workflow` 測試固定 workflow 的取檔與安裝順序。
- （由 Thala 在 v0.0.1 正式環境中自行完成：issue #85 由 agy 擔任 builder、全程零介入。）
- Core 讀取 facts 後、取代 Ready job 之前，該 job 已被啟動時，reconcile 不再因「只接受 Ready job」而失敗；改由下一輪重新推導，不重複派工。
- agy 的額度用盡（Individual quota reached）判為週額度用盡並改派其他模型；單獨的 RESOURCE_EXHAUSTED 判為限流並等待。
- claim 以 Done 結案後，寫入父子 claim 的終局 view；已結案的 view 不再因全域序號前進而顯示過期。
- 外連擷取的 stop 路徑：主流程與訊號處理對同一個子行程重複等待，CPU 吃緊時會把已排空的擷取誤記為「capture drain unproven」；改為由子行程自行記錄結束狀態，無法證明排空時仍視為未完成。
- （以上由 Thala 在 v0.0.1 正式環境中並行完成。）
- 修正：`read_proc_stat` 以替代字元讀取 `/proc/<pid>/stat`，程序名稱被截在多位元組字元中間時不再使 `process_map` 失敗（325e542d、119fb57e 事後審查找到的缺陷，owner Q53、Q54）。
- 修正 managed local 檔案擁有者測試：以暫存 fixture 檔案的 SHA-256 建立 release id 與 manifest，確保與 binary 內容一致。
- 修正 migration 同一交易內建立稽核表後，後續 migration 的 witness 寫入未留下 attested 紀錄。
- 修正 monitor 遇到超過資料庫通知序號高水位的 cursor 時回報 CursorExpired，讓 consumer 重新查詢狀態。
- 修正測試假探針在並行 fork 時偶發無法執行的競態。
- 補齊 `docker/tests/wp4a2-process-probe/Cargo.lock` 中 thala-daemon 缺少的 rustix 依賴（只動 workspace crate 依賴，第三方版本不變），並在 `lint.rs` 新增只讀檔案的 probe 鎖檔與根目錄鎖檔一致性測試。
- `s17c_9_r3_install_recovers_from_transient_etxtbsy` 的嘗試次數改為至少 3 次並確認注入確實發生；`m5_aud5_watch` 時限改為 20 秒，證據檔出現後即以 TERM 結束 watch。
- 修正 image-builtin promotion 失敗後 daemon 重啟反覆自動重試，並在 doctor 說明處理方式。
- 修正已取代且從未啟動的 builder worktree 無法回收，造成 workspace 容量耗盡。
- 修正 release fixture schema 版本，讓其跟隨最後一個正式 migration。
- release 的 retain_backups 與 retention 的備份判定走訪位置一致：判定選中但沒有 promotion 紀錄的檔不刪，卻仍算已處理，不再多刪較新的有紀錄備份；prune_backups 的閉包改回報已刪、不刪、失敗三種結果。
- release 的 retain_backups 改與 retention 共用同一個備份保留判定，且只刪檔名出現在 promotion 紀錄 backup_path 的備份；操作者放在 backups 目錄的其他檔案、symlink 與無紀錄的 sqlite 檔不再被刪除（#11）。
- 修正 root 測試執行 git worktree prune 時的儲存庫擁有權檢查。
- 修正 root 測試夾具的 Git worktrees 鎖定佔位，避免 prune 後布局消失。
- 修正 root 測試的 runtime 目錄擁有者與權限，使其符合 baseline 目錄檢查。
- 受管的同 UID 直接部署執行 CargoTest gate 時，與容器部署一樣回收由 wrapper 收養的孤兒程序；先前以 `/proc/<pid>` 判斷程序結束的 4 項測試必定失敗，integration gate 無法通過。
- 修正取樣執行緒停止後測試過早檢查系統執行緒目錄，造成的偶發失敗。
- 修正 retention 清理唯讀 skill mount、cache 與其他目錄時的權限不足，並避免改動樹外硬連結檔案的權限。
- 修正 claim 結案後終局 view 殘留受阻狀態，並驗證父子 claim 的狀態跨 tick 保持一致。
- 修正 root 測試夾具的 Git worktrees 目錄與佔位檔權限，使其符合 layout 建立的模式。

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
