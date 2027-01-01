# 新增 harness 或模型

從評估到開放派工的順序。前一步通過才做下一步，任何一步不通過就停在那裡，不影響現有派工。

| 情況 | 需要的步驟 |
|---|---|
| 現有 harness 加一個模型 | 1、4、5 |
| 新的 harness | 全部 |
| 只更新 CLI 版本 | 2、4 |

## 1. 評估

先用固定的題目試跑，留下分數、費用、時間與日期，不以臨時的幾個問題代替。[PatchMUD](https://github.com/hamanpaul/paulsha-patchmud) 可用於這一步。

- 確認訂閱或 API 方案能在命令列使用這個模型，並記下實際的模型名稱。大小寫必須與 CLI 回報的完全相同。
- 確認授權條款允許自動執行。
- 分數接近時不要勉強排名，先給與現有模型相同的 tier，累積實際結果後再調整。

## 2. 放進映像

新的 harness 先完成 [adapter 與免費訊號測試](../scheduling-policy.md#新的-harness先完成-adapter-與免費訊號測試)，再處理映像：

1. 在 `docker/versions.env` 與 `docker/harness/` 釘住 CI 使用的版本，需要時加 wrapper。正式映像會安裝建置當下的版本。
2. `docker/generate-harness-versions.py` 要能解析這個 CLI 的版本輸出。
3. 沒有提供執行檔時仍要能建置，並在 `thala.harness-absent` 標示。
4. 依 [j1](j1.md) 建置，確認映像 label 列出的版本正確。

這時 `dispatch_enabled` 保持 `false`。

## 3. 交付憑證

- **用 Thala 專用的登入，** 不複製平常使用的那一份。會輪替的登入共用時，任何一方換新都可能讓另一方失效。
- 有長期 token 的優先使用，例如 [Claude](m5-claude-long-lived-token.md)。
- 只有會輪替的登入時，要確認 job 內換新的登入會存回。目前只有 Codex 支援，新的 harness 須一併處理。
- 放進來源目錄後執行 `thala-ctl sync-creds --harness <名稱>`。只核對檔案是否存在與時間，不輸出內容。

## 4. 確認真的能用

`refresh --agents` 顯示可用只代表找得到登入，**一定要有一張真實的 job 成功才算數。**

1. 在獨立的 instance 啟用派工，送一張只允許這個模型的小 claim。
2. 用 `thala-ctl exec inspect --claim <claim> <job>@<attempt>` 確認：實際模型名稱正確、token 用量大於 0、派工紀錄沒有換成別的模型。
3. 分別確認額度用盡、登入失效與逾時的分類正確。無法觸發時，以去識別的真實輸出測試。

## 5. 開放派工

依[新增模型的四個步驟](../scheduling-policy.md#新增模型或-harness)更新模型表、tier、策略與授權，最後才修訂授權。另外確認：

- **獨立審查：** reviewer 的 tier 必須高於 builder，而且是不同的模型。加入後每個角色都還有可用的組合。
- **並行上限與預算：** 新訂閱要設定並行格數與額度守門線。使用 API 的模型要先有預算上限。
- 先讓一個 repo 使用，看過[表現統計](../scheduling-policy.md#表現統計)再擴大。

## 6. 移除或到期

模型下架、方案到期或表現不佳時：

1. 套用不含這個模型的新策略，不再選用它。
2. 修訂未結案 claim 的授權，換成仍可用的模型。沒有替代模型的先暫停。
3. 確認沒有執行中的 job 使用它，再從設定移除。
4. 整個 harness 都不用時，`dispatch_enabled` 改為 `false`，再執行 `thala-ctl sync-creds --remove <名稱>`。

歷史紀錄保留，不需要清理。

## 已知問題

| 現象 | 原因與處理 |
|---|---|
| 版本解析失敗或顯示不對 | CLI 的版本輸出多了文字或換行。修正解析並加入該輸出的測試 |
| 顯示已登入，job 卻失敗 | 登入檔存在但已失效，或與平常使用的登入互相輪替。改用專用的登入 |
| job 完成卻判為 contract violation | 讀不到實際執行的模型，或模型名稱與設定不完全相同 |
| 在映像內找不到 node 等工具 | CLI 依賴的程式不在 job 的 `PATH`。在映像內實跑，不以主機結果代替 |
| 失敗後一直重試同一個模型 | 沒有對應的失敗標記，被歸為 `unknown`。補上標記與測試 |
| 額度一直是未知 | 沒有免費的查詢方式。不要以付費呼叫查詢，保持未知 |
