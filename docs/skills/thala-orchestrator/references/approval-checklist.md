# 核准前檢查與整合

## 核准前清單（全部通過才 decide）

1. **解析 ship commit**：由 status 的 digest 找到 `refs/thala/ship/<claim>/<digest>`，確認它以目前的受管分支為基準（merge-base 等於受管分支頂端）。
2. **讀 diff**：看完整 diff（濾掉含 TOKEN、API KEY、SECRET、PASSWORD 的行）。對照卡片的目標、非目標與驗收，逐項確認：
   - 改動是否超出卡片範圍；範圍外的改動是否必要（例如 schema 版本升級的連帶影響），並記錄判斷。
   - 測試是否真的驗證了卡片要的行為，而不是只驗證實作細節。
   - 既有測試的斷言是否被改；被改時是否有授權與合理理由。
3. **政策與靜態檢查**：repo 的 policy 檢查無失敗；fmt、clippy（含 test-support）、Windows 交叉檢查（check 與 clippy）、domain 相依、fixture 檢查全過。注意靜態檢查日誌要確實重新檢查了改動的 crate；沒有 Rust 改動時，某些步驟沒有重新編譯是正常的。
4. **依改動類型加跑**：

| 改動 | 加跑 |
|---|---|
| 需要 root 的測試、受管啟動檢查、UID 隔離、volume、state DB 權限 | 在拋棄式容器以 root 實跑相關測試檔（以合併後的 ship commit 為準） |
| launch、wrapper、gate runner | 該部署的 launch 驗證；改 gate runner 時以 gate 的方式自跑一次 |
| docker 或部署腳本 | 腳本的回歸測試與語法檢查；必要時在 ship commit 上跑對應的 cargo 測試 |
| schema 或 migration | 升級、全新安裝、降版保護、回滾的測試都要過；確認 migration 寫法符合降版夾具的解析規則 |

5. **自審結論**：沒有中、高嚴重度問題才核准；低嚴重度記入決策紀錄即可。有中、高嚴重度問題時撤回送 rN。核准問題後面列出的不阻擋意見也要逐項判斷，屬實又不急的開 issue 追蹤。
6. **寫決策紀錄後 decide**：紀錄包含 ship commit、digest、基準、檢查結果與要點。decide 後確認 claim 結案、受管分支前進到 ship commit。

## 整合

- 累積一批合併後，把受管分支快進到整合分支，跑完整驗證：policy、fmt、clippy（含 test-support）、Windows 交叉檢查、domain 相依、fixture、全 workspace 測試（不開 test-support）、daemon 的 test-support 測試、crash point 測試、root 模式測試。
- 送進上游用 [`thala-ctl deliver`](../../../deliver.md)，它會依序做 preflight、PR、等 CI 與審查。停下來時依訊息處理再重跑。
- **全綠才推備份分支**；任一步失敗就不推，先查原因。
- 驗證耗時長、會佔住重負載資源；在沒有待核准候選時跑，或接受核准前檢查排在它後面。
- 只在 CI 執行的部分（其他架構、image 建置與容器驗收、Windows 原生）要在出關前另外驗證。
- 失敗的處置見 `troubleshooting.md` 的「整合失敗」。

## 回報

核准後的回報包含：合併了什麼、檢查結果、對正式環境的影響（是否要換版才生效）、下一步。不要把「合併張數」當成進度的主要指標；以里程碑出關條件或交付項的狀態為準。
