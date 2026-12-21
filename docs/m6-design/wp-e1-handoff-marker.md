# WP-E1：handoff marker 設計 r1

## 1. 範圍與依據

本設計針對受管分支 `01cb9e28`。依 [M6 規格](../m6-spec.md) §7.1、§7.2、§8 安裝後驗證、§8A.4、X11～X13，及[計畫](../refactor-plan-v0.3.10.html) §17E.2（1331 行），marker 記錄交接時已成立的條件；不宣告 M6 出關。十七步的順序與編號保持不變：WP-D1 §9 的第 15 步包含 smoke 和 marker（`docs/m6-design/wp-d1-cortex-replacement.md:1386`），第 16 步才開放送件。§6.2 的 doctor 後驗證屬第 14 步的一部分。

## 2. 現況與根因

`crates/thala-domain/src/replacement_fence.rs:570` 的 Doctor 成功直接進 ProductionSmoke，`:573` 的 smoke 成功進 EnableThala；沒有安裝後驗證或 marker。`crates/thala-daemon/src/installer/host.rs:741` 執行 doctor，`:750` 執行第 15 步，`:823` 執行第 16 步；`:816` 將 smoke 完成存入 journal。現有 `FileReplacementJournal` 在 `crates/thala-daemon/src/installer/replacement_journal.rs:135`，寫入沿用 `host.rs:358` 的 journal 原子保存；尚無交接證據登記。現有 installer CLI 的 run、resume 入口在 `host.rs:950`，Thala CLI 在 `crates/thala-daemon/src/cli.rs`；兩者都沒有 marker 查詢。此缺口違反 §6.2、§7.1、§7.2 所需的時序，而非既有功能的使用方式問題。

## 3. 存放位置與格式

| 方案 | 取捨 |
|---|---|
| 正式 SQLite 增加只增不改的表 | 命令可讀且一般 DB 操作可由 trigger 限制，但要新增 migration 與防修改 trigger，並耦合正式 DB 生命週期。參照 DB 身分現有欄位 `crates/thala-domain/src/replacement_fence.rs:141`。 |
| installer state 目錄的檔案 | 選用。與 journal 同一部署設定定位，直接部署同 UID 可讀寫；一般 claim 流程沒有此寫入接點，查詢命令可離線讀取。沿用 `host.rs:345`、`:358` 的 state 與持久化模型，不需 migration。 |

使用 state 目錄 `handoff-marker.json`，JSON schema 版本 1：`written_at`（UTC RFC3339）、`installer_run_label`、`db_identity`、`thala_version`、`image_digest` 或 `binary_digest`（對實際交接產物提供至少一個 SHA-256）、`evidence_manifest_sha256`。run 與 DB 身分沿用 `crates/thala-domain/src/replacement_fence.rs:130`、`:141`；產物 digest 對應同檔 `:139`。證據清單 digest 為下節凍結清單的原始位元組 SHA-256。以 installer 獨佔鎖內的同目錄暫存檔、flush/fsync、不可覆蓋的原子建立及目錄同步持久化；不可用一般 rename 覆蓋已有 marker。檔案權限限 owner，查詢在同 UID 下運作。這防止一般 claim 流程改寫，並非對同 UID 的惡意程序提供防竄改保證（§7.2；現有 installer 鎖與 journal 見 `host.rs:430`）。

## 4. 證據登記

主 agent 在交接前於 installer state 的 `handoff-evidence.json` 登記，installer 只讀。schema 版本 1 的 `entries` 每筆包含 `condition`、`evidence_path`、`sha256`、`registrant`、`recorded_at`；路徑相對於 state 目錄，檔案以原始位元組計算 SHA-256。每條件可有多筆，清單本身是凍結的交接證據索引。依 §1.2 X2、X4、X5、X6、X7 和 X12、X13 的驗收內容，登記：

- X2：真實 adapter 的 C9-R1、C9-R2 與既有 C9 測試結果。
- X4：各啟動與寫入入口的驗證；X5：四個恢復情境的測試結果。
- X6：相同 image digest 的直接與容器部署彩排；X7：四種存活情境、doctor 與 A-R4 處置證據。
- X12：§8 各項交接前部分的完成證據；安裝後結果由 installer 的 journal 記錄，不由主 agent 預填。
- X13：交接日使用版本的 Thala gate 與本機驗證結果及失敗項分類處置；原因不明不算處置。記錄版本與產物 digest 供核對；§8A.4 出關時的 PR 與 main CI 不屬交接時點。
- MVP qualification：M5 出關紀錄，供計畫 §17E.2 的第一項核對。

主 agent 對每項附可供判讀的結果及適用版本；installer 驗證必要條件代碼、檔案存在可讀、每筆 digest、X13 結果與交接版本一致，缺項或不符時列出條件並停止。登記表不代替對結果的判斷：主 agent 負責確認各證據符合規格，installer 核對其登記及完整性，不連網或查 GitHub。驗證時固定讀取清單及證據內容，對所讀內容計算 digest，marker 綁定該清單；續跑重新核對。此接點置於 `host.rs:816` 之後、`:823` 之前（§7.2、§8A.4）。

## 5. 安裝後驗證接點

| 方案 | 取捨 |
|---|---|
| 併入第 14 步 | 選用：doctor 成功後執行各子檢查並逐項存 journal，全部成功才回報 Doctor 成功。沿用 `host.rs:741` 與 `replacement_fence.rs:570`，不改十七步編號。 |
| 新增第 18 個步驟或重編步驟 | 雖可獨立顯示，卻改變 §6.1 的十七步編號或順序；不採用。 |

依 §8、`docs/m6-spec.md:482`：#84 讀正式受管 repo 的 integration gate 定義，確認 revision 3，並把實際 gate 逾時與 owner 當前簽核值比較（目前簽核為 7200 秒，§11 第 13 項；不可將未來變更硬編碼成固定門檻）；#43 檢查正式受管 repo 的 object store 權限符合 M5 出關報告第 5 節，重啟 daemon 一次並確認正常啟動；#32 讀正式設定，確認每個 agent job 編譯及測試執行緒上限皆為 8。記錄實測值、預期值、結果與時間，不記憑證。

在 `InstallerRunRecord` 的第 14 步進度中記錄子項 intent／結果，沿用 `FileReplacementJournal` 的 intent/result 模型（`replacement_journal.rs:236`）及 `host.rs:354` 的保存。重啟前先記 intent；中斷後先觀察 daemon 狀態，再完成一次可驗證的重啟與健康檢查，避免把 intent 當成功。失敗記明項目並停留第 14 步、不開放送件；修正後續跑失敗或未完成項，已完成項在身分及設定仍一致時沿用，否則重新驗證。所有項完成並持久化後才進第 15 步；不重新初始化 DB（§6.2）。

## 6. 寫入條件與流程

在 `host.rs:816` smoke done 已持久化後、第 16 步 `host.rs:823` 開放前，逐項核對 §7.2：

1. MVP qualification 已通過（M5 出關紀錄）；replacement install 第 1～14 步完成；第 15 步正式 smoke 通過（計畫 §17E.2）。
2. X2、X4、X5、X6、X7 證據已登記；X12 交接前部分已登記，且 §8 安裝後驗證在第 14～15 步之間通過；X13 在交接日使用的版本上成立，以 §8A.4 交接時點為準。

X9 與 X10 不是 marker 條件（§7.2）。任何一項不成立、證據缺漏或 digest 不符，拒絕寫入，列出未滿足項、停止 installer 並維持 intake 關閉；不將第 15 步記為成功。核對通過後寫 marker，確認持久化，再記 journal 結果並推進 EnableThala。若落盤後、journal 保存前中斷，續跑讀既有 marker，核對 run、DB、版本及清單 digest 與本次綁定相符後補 journal，絕不重寫；不符或損壞則停止回報，不能覆蓋或開放送件。若 journal 已記 marker 完成但檔案缺失或不符也停止。這是 §7.1、§7.2 的恢復規則，對應 `host.rs:816`、`:823` 與 `replacement_fence.rs:573`。

## 7. 查詢與寫入後行為

新增 `thala-installer handoff --config <config>`，沿用 `host.rs:950` 的 CLI 與設定解析定位 state；不依賴 daemon 在線。標準輸出為單一 JSON：存在時 `{"present":true,"marker":{...}}`，exit 0；不存在時 `{"present":false,"marker":null}`，exit 0。讀取錯誤或格式不合法時標準錯誤輸出說明、exit 1，不誤報不存在。查詢不寫檔。依 §7.2、`host.rs:823`，marker 寫入後唯一的安裝流程差異是允許進第 16 步開放送件；Thala 的一般 claim 執行與排程不因 marker 改變。查詢是狀態讀取，不是新的授權判定。

## 8. 拆卡建議

1. **證據與查詢**：`crates/thala-daemon/src/installer/host.rs`、`replacement_journal.rs` 及相關測試。驗收：主 agent 登記格式可讀，缺項、損壞與 digest 不符可辨識；查詢存在、缺失、損壞及退出碼。無相依。依 §7.2、`host.rs:950`。
2. **第 14 步驗證**：`crates/thala-daemon/src/installer/host.rs`、`installer.rs`、target adapter 與測試、必要的 `crates/thala-domain/src/replacement_fence.rs`。驗收：#84、#43、#32 各成功與失敗、重啟中斷及續跑皆可驗證，失敗不進 smoke；相依第 1 卡的 journal 模式。依 §6.2、§8、`host.rs:741`。
3. **marker 與接續**：`host.rs`、`replacement_fence.rs` 與相關測試。驗收：§7.2 每項缺失均停止且不開放送件，全部通過才落盤；落盤前後各中斷點續跑、既有 marker 不覆寫、身分衝突拒絕；相依第 1、2 卡。依 §7.1、§7.2、`host.rs:816`。

各卡的 plan tasks 必須為每條 machine gate 驗收新增持久的自動化測試，以暫存目錄、暫存 DB 與合成證據測試候選版本。owner 需提供交接時實際簽核的 gate 逾時及可判讀的 X13 證據；若簽核值變更則以新簽核為準，無新增政策裁決要求。同 UID 的存取邊界是既有 owner 裁決，不宣稱可抵擋同 UID 的刻意修改（§6.2、`host.rs:430`）。
