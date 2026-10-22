# M5 spike 結論（骨架）

> WP0（`m5-skeleton`）建立的骨架。每個 spike 一節，**結論欄留空待 spike 執行**。
> 規則（規格 §13.1 第 4 點、S-50）：spike 只用離線套件內容或免費命令（`--version`、`--help` 等），
> **不得送付費 prompt**；spike 不合併進主線，只產出本檔的結論。
> 不確定旗標的決定方式以本檔為準，不得在實作中寫死未經 spike 確認的值。

## SP1 codex 設定鍵與 env_pointer（WP10 首步）

來源：規格 §9.2 第 2 點。範圍：`@openai/codex 0.162.1` 套件內容與其自帶說明；停用 plugin／marketplace、
清空 MCP server、指向設定根目錄的環境變數（`env_pointer`）。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 停用 plugin／marketplace 的設定鍵 | 待 SP1 | 待 SP1 | 待 SP1 |
| 清空 MCP server 清單的設定鍵 | 待 SP1 | 待 SP1 | 待 SP1 |
| 設定根目錄環境變數名（`env_pointer`） | 待 SP1 | 待 SP1 | 待 SP1 |
| 範本鍵與 `config_files` 形狀 | 待 SP1 | 待 SP1 | 待 SP1 |

## SP2 pi 1.3.0 Vertex provider 值與金鑰變數（WP9 首步）

來源：規格 §9.4 第 2 點。範圍：離線讀 `docker/harness/package-lock.json` 鎖定的 pi 1.3.0 套件（`@google/genai` 已含）。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| `--provider` 值 | 待 SP2 | 待 SP2 | 不適用 |
| 模型 id `gemini-4-argon` 的寫法 | 待 SP2 | 待 SP2 | 不適用 |
| 金鑰的環境變數名與認證形式 | 待 SP2 | 待 SP2 | 不適用 |
| project／location 設定方式 | 待 SP2 | 待 SP2 | 不適用 |

## SP3 copilot 非互動旗標與憑證形式（WP11 首步）

來源：規格 §9.5 第 1 點。範圍：只用 `--version`、`--help` 類免費命令；owner 啟用前不得送付費 prompt。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 非互動旗標 | 待 SP3 | 待 SP3 | 不適用 |
| discovery 命令與停用訊息原文 | 待 SP3 | 待 SP3 | 不適用 |
| prompt 傳遞方式（stdin 或檔案） | 待 SP3 | 待 SP3 | 不適用 |
| model 可觀測位置、憑證檔形式、鎖版 | 待 SP3 | 待 SP3 | 不適用 |

## SP4 GitHub 304 與條件請求（WP15，T1 前完成）

來源：規格 §11.1 第 5 點（SP4）。範圍：首次 200＋ETag、第二次 304 重用 snapshot（只適用 `pr:`／`provider:github` key）；
把 `hourly_request_limit` 調到極小，確認 budget 耗盡只讓相依 step waiting。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 首次 200 與 ETag | 待 SP4 | 待 SP4 | 不適用 |
| 第二次 304 重用 snapshot | 待 SP4 | 待 SP4 | 不適用 |
| budget 耗盡時的相依 step 行為 | 待 SP4 | 待 SP4 | 不適用 |

## SP5 host 外連紀錄工具與版本（WP8）

來源：規格 §9.3 第 1 點。範圍：容器 network namespace 對外介面（bridge／veth）上的 conntrack 與 SNI 收集工具與版本。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 採用的收集工具與版本 | 待 SP5 | 待 SP5 | 不適用 |
| 對外介面（bridge 或 veth）的選擇 | 待 SP5 | 待 SP5 | 不適用 |
| TCP／UDP 與 DNS 覆蓋範圍 | 待 SP5 | 待 SP5 | 不適用 |

## SP6 JEV 端點、usage 形狀與 curl 執行期（WP14）

來源：規格 §10.5 第 5～6 點（JEV 實作）與 §4.14。範圍：`JEV_ENDPOINT_PATHS` 定稿、回覆 usage 的欄位形狀、
`question_revision` 對照版本、`curl` 是否需在執行期 stage、旗標支援。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| JEV endpoint path 定稿 | 待 SP6 | 待 SP6 | 不適用 |
| usage 欄位形狀（`input_tokens` 等） | 待 SP6 | 待 SP6 | 不適用 |
| `question_revision` 對照版本 | 待 SP6 | 待 SP6 | 不適用 |
| `curl` 執行期 stage 與旗標支援 | 待 SP6 | 待 SP6 | 不適用 |
