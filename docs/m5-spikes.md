# M5 spike 結論

> WP0（`m5-skeleton`）建立骨架；本版為 SP1、SP2、SP3、SP5、SP6 的離線／免費命令結論（執行日 2026-10-22）。SP4 於 2026-10-26 以 owner 既有 gh 登入實測（m5-owner-33：不另開唯讀 PAT）。
> 規則（規格 §13.1 第 4 點、S-50）：spike 只用離線套件內容或免費命令（`--version`、`--help` 等），
> **不得送付費 prompt**；spike 不合併進主線，只產出本檔的結論。
> 不確定旗標的決定方式以本檔為準，不得在實作中寫死未經 spike 確認的值。
>
> **共通限制**：本機沒有映像鎖定的真套件（`thala-ci-test:local-wp14` 內的 `codex`／`pi` 是 fake wrapper，`codex --version` 印 0.162.1 但非真 binary）。
> 因此 SP1 用本機 codex **0.163.0**（規格鎖 0.162.1）、SP2 用本機 pi **1.4.0**（規格鎖 1.3.0）、SP3 用本機 copilot **1.0.59**（靜態讀套件）。
> 每條結論標「已驗證（本機版本）」或「推論／需在鎖定版複核」；WP9／WP10／WP11 首步須在鎖定版重跑本檔列出的驗證命令。
> 所有暫存（含 SP1 的測試用 `CODEX_HOME`）都在 session scratchpad，未動 repo、未動 `~/.codex`、`~/.pi`。

## SP1 codex 設定鍵與 env_pointer（WP10 首步）

來源：規格 §9.2 第 2 點。範圍：`@openai/codex 0.162.1` 套件內容與其自帶說明；停用 plugin／marketplace、
清空 MCP server、指向設定根目錄的環境變數（`env_pointer`）。

方法：`codex --version`／`--help`／`exec --help`／`features list`／`mcp list`／`plugin marketplace list`／`doctor --help`，
全部在一個**空的測試用 `CODEX_HOME`**（只放一個 `config.toml`，內含一個假 MCP server `demo`＝`echo hi`）下執行，不送 prompt；另對 binary 做 `strings` 取鍵名線索。
本機為 0.163.0（binary 在 `@openai/codex-linux-x64/vendor/.../bin/codex`，npm 套件本身只是載入器，沒有 JSON schema 或文件可讀）。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 停用 plugin／marketplace 的設定鍵 | 設定鍵為 feature flag：`features.plugins=false`，同時關 `features.remote_plugin=false`（遠端／官方 marketplace 來源）與 `features.apps=false`。形式可為 config.toml `[features]`、launch argv `-c features.plugins=false` 或 `--disable plugins --disable remote_plugin --disable apps`（兩者等價，`--disable` 的 help 原文：Equivalent to `-c features.<name>=false`）。已驗證（0.163.0）。marketplace 來源清單本身（`codex plugin marketplace add/list/remove`）沒有找到「全域禁止」鍵；空 `CODEX_HOME` 下 `plugin marketplace list` ＝ `No plugin marketplaces in scope`，所以以「不供應 marketplace 設定＋關 flag」為準。 | `codex features list -c features.plugins=false` → `plugins stable false`；`codex features list --disable plugins --disable remote_plugin --disable apps` → 三者皆 `false`；預設為 `plugins true`、`remote_plugin true`、`apps true`；`plugin_sharing true`、`hooks true` 另存（WP10 要不要一併關由 owner 決定，本 spike 未驗其副作用）。 | **可繞過**：argv `-c`／`--disable` 只對該次 codex 行程有效；danger-full-access 下 agent 可另啟 codex 子程序不帶這些參數、改 `CODEX_HOME` 指向自己的目錄、或寫自己 HOME 下的設定。root 擁有的 `config.toml`（見第 4 列）可擋「改檔」但擋不了「換 `CODEX_HOME`」。唯一可能有強制力的是下述 managed `requirements.toml`，需實測。 |
| 清空 MCP server 清單的設定鍵 | **`-c mcp_servers={}` 無效**：它是與 config.toml 合併，`demo` 仍列出（已驗證）。可行形式：(a) 逐一停用 `-c mcp_servers.<name>.enabled=false` → `mcp list` 顯示 `disabled`（已驗證）；(b) 讓設定根目錄的 `config.toml` 根本不含 `[mcp_servers.*]`（由 root 寫的範本控制全部內容）——這才是「清空」的可靠作法；(c) `-c mcp_servers.demo=null` 報錯（不可用）。結論：範本採 (b)，不用 argv 覆寫；專案層 `.codex/config.toml`（job worktree 內）是否會再注入 MCP 未驗，WP10 須用 fake 專案層設定驗一次（0.162.1）。 | `codex mcp list`（base）→ `demo echo hi … enabled`；`-c 'mcp_servers={}'` → 同樣 `enabled`；`-c mcp_servers.demo.enabled=false` → `disabled`；`-c mcp_servers.demo=null` → 解析錯誤（`in mcp_servers.demo`）。 | **可繞過**（同上）：argv 或使用者層檔案都可被 agent 以自己的 UID 另起 codex 並指向自己的 `CODEX_HOME`；MCP 清單的「來源」若在 agent 可寫處就不可信。root 擁有的 config 根目錄只在 codex 實際用它時才有效。 |
| 設定根目錄環境變數名（`env_pointer`） | **`CODEX_HOME`**（預設 `~/.codex`）。已驗證：設 `CODEX_HOME=<dir>` 後 `<dir>/config.toml` 被讀取（`mcp list` 列出其中的 `demo`、`features list` 反映其 `[features]`）。注意：`CODEX_HOME` 位於 `/tmp` 下時 codex 警告 `Refusing to create helper binaries under temporary dir`（不致命，但範本目錄不得放 `/tmp`，用 `/run/thala/...` 以外的 root 擁有持久路徑，並確認警告不出現）。另有 `CODEX_SQLITE_HOME`（binary 字串，被 requirements 的 `sqlite_home` 覆蓋；本 spike 未驗行為）。`-p/--profile` 另指 `$CODEX_HOME/<name>.config.toml` 疊加層（`exec --help` 原文：Layer $CODEX_HOME/<name>.config.toml on top of the base user config）。 | `CODEX_HOME=<tmp> codex mcp list` 與 `features list` 結果如上；`codex exec --help`／`codex --help` 的 `-c`、`--enable/--disable`、`--strict-config`（Error out when config.toml contains fields that are not recognized）；`-p` 說明。 | **可繞過**：環境變數由 launch 者設定，agent 在同容器內可對子程序設不同值。若 job HOME 內仍有 `~/.codex`，agent 也可直接用它。 |
| 範本鍵與 `config_files` 形狀 | 建議範本（`$CODEX_HOME/config.toml`，root 擁有 0444，位於 root 擁有的父目錄，**不含 `[mcp_servers]`**）：<br>`[features]`<br>`plugins = false`<br>`remote_plugin = false`<br>`apps = false`<br>`config_files` 出貨表一筆：目的路徑 `<config_root>/config.toml`、內容為上述範本、0444、root:root、`create_new`；`env_pointer = "CODEX_HOME"`（值＝`<config_root>`，不含 secret）。launch argv 再加 `--disable plugins --disable remote_plugin --disable apps` 作縱深（皆不放寬沙箱）。F-CDX2 預期值＝上列三個 `false` 與 `CODEX_HOME`。**managed 強制層**：binary 字串顯示 codex 讀 `/etc/codex/requirements.toml`（enterprise／管理員層，含 `feature_requirements`、`allowed_sandbox_modes` 等「最嚴格者勝」欄位）與 legacy `managed_config.toml`；若 `feature_requirements` 能把 `plugins` 鎖為 false，這是**唯一不被 agent 的 env／argv／HOME 設定覆蓋**的路徑（檔案 root 擁有、固定絕對路徑）。鍵的確切語法、生效與否在 0.163.0 **未驗**（僅字串證據），WP10 首步須在 0.162.1 以 fake requirements.toml＋`codex features list` 驗證，若有效則改採 managed 層為主、`CODEX_HOME` 範本為輔。 | `strings` 於 binary：`/etc/codex`、`requirements.toml`、`feature_requirements`、`allowed_sandbox_modes`、`allowed_approval_policies`、`legacy managed_config.toml (MDM)`、`CODEX_HOME`、`CODEX_SQLITE_HOME`；`features list` 的 `plugins`／`remote_plugin`／`apps`／`plugin_sharing`／`hooks` 條目。 | 範本檔：**可繞過**（換 `CODEX_HOME`）。`/etc/codex/requirements.toml`：**推論為不可由 agent 繞過**（root 擁有、固定路徑、「最嚴格者勝」），但未驗；容器內若 agent 能 root 或掛載覆蓋則無效（M4 已 cap-drop／no-new-privileges）。在複核前，依規格 §9.2：codex 外連驗收以 host 端連線紀錄（SP5／§9.3）為主證據，設定層停用只算縱深防禦。 |

待複核（0.162.1）：(1) 上述全部命令在真 0.162.1 binary 上重跑，確認鍵名未在 0.162.1→0.163.0 間改動（`features list` 的 stage 值可能不同）；(2) `/etc/codex/requirements.toml` 的 `feature_requirements` 語法與是否擋 `-c`／換 `CODEX_HOME`；(3) 專案層 `.codex/config.toml` 的 MCP 注入。

## SP2 pi 1.3.0 Vertex provider 值與金鑰變數（WP9 首步）

來源：規格 §9.4 第 2 點。範圍：離線讀 `docker/harness/package-lock.json` 鎖定的 pi 1.3.0 套件（`@google/genai` 已含）。

方法：離線讀本機 pi **1.4.0**（`@earendil-works/pi-coding-agent` 與其 `node_modules/@earendil-works/pi-ai`，`@google/genai` 版本 2.21.0，與 lockfile `:535` 的 2.21.0 相同）的 `docs/providers.md`、`dist/env-api-keys.js`、`dist/api/google-vertex.js`、`dist/providers/data/google-vertex.json`、`CHANGELOG.md`。未呼叫任何模型、未執行 pi。
lockfile 對照：`@earendil-works/pi-coding-agent` 與 `pi-ai` 皆鎖 1.3.0。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| `--provider` 值 | **`google-vertex`**（規格暫定值正確）。`--provider <name>` 只限縮 `--model` 查找、且**必須搭配 `--model`**（`docs/cli.md`）；也可用 `--model google-vertex/gemini-4-argon`。pi 1.4.0 額外有 `--api-key <key>`（非持久覆寫，會進 argv，**不得使用**）。 | `providers/data/google-vertex.json` 頂層 key＝`google-vertex`，每個模型 `"api":"google-vertex","provider":"google-vertex"`；`env-api-keys.js:87` `"google-vertex": "GOOGLE_CLOUD_API_KEY"`；CHANGELOG 多處以 `google-vertex` 稱呼。 | 不適用 |
| 模型 id `gemini-4-argon` 的寫法 | **`gemini-4-argon`**（目錄 key `chat:gemini-4-argon`，`id`＝`gemini-4-argon`，name `Gemini 4 Argon`，`reasoning:true`，thinking 等級 low/medium/high，contextWindow 1048576，maxTokens 65536，cost input 2／output 10／cacheRead 0.1（USD/Mtok）；`baseUrl` 為 `https://{location}-aiplatform.googleapis.com`）。**1.3.0 是否含此目錄項**：CHANGELOG 的 1.3.0 節（2026-10-15）已有「Fixed Gemini 4 Argon requests on Google Vertex failing with "Thinking budget is not supported"」，可推論 1.3.0 已含該模型；1.4.0 節（2026-10-21）無 Vertex／Gemini 目錄變動。但目錄為 `models.generated` 資料，**需在 1.3.0 上以 `pi --list-models` 類免費命令或讀其 `providers/data/google-vertex.json` 複核**。注意：pi 以 `PI_OFFLINE`／`pi update --models` 控制目錄更新，容器內應設 `PI_OFFLINE=1` 以免目錄被改。 | `google-vertex.json`（上述欄位）；`api/google-shared.js:43` 註解 `Match Gemini 4 and later, such as gemini-4-argon (#10890)`；CHANGELOG `:98`（1.3.0 節）；`docs/environment-variables.md` 的 `PI_OFFLINE`。 | 不適用 |
| 金鑰的環境變數名與認證形式 | **三種形式**（`docs/providers.md` §Google Vertex AI；`env-api-keys.js:134-145`；`api/google-vertex.js:42-46`）：(1) **API key（express mode）**：環境變數 **`GOOGLE_CLOUD_API_KEY`**；程式用 `new GoogleGenAI({vertexai:true, apiKey})`，**不需** project／location；(2) **ADC**：`GOOGLE_CLOUD_PROJECT`（或 `GCLOUD_PROJECT`）＋`GOOGLE_CLOUD_LOCATION`＋`gcloud auth application-default login` 產生的 `~/.config/gcloud/application_default_credentials.json`；(3) **服務帳號 JSON**：`GOOGLE_APPLICATION_CREDENTIALS=<json 路徑>`＋project＋location（pi 以 `googleAuthOptions.keyFilename` 傳入）。**express mode 支援**（即 (1)）。優先序：API key 存在即走 (1)；字串 `gcp-vertex-credentials` 與 `<...>` 形式的佔位符被視為「無 key」而退回 ADC。**建議**：Q-E7(a) 的「專屬服務帳號只授 `aiplatform.user`」對應 (3)，key 檔為服務帳號 JSON，wrapper 設 `GOOGLE_APPLICATION_CREDENTIALS` 指向 job HOME 內 0600 檔、另設 project／location；若 owner 改用 express API key，則 `provider_env` 只需 `GOOGLE_CLOUD_API_KEY`（由 wrapper 從 key 檔讀入，不進 argv）。規格 S-33 暫定值 `GOOGLE_CLOUD_API_KEY` 屬 (1) 且成立。兩種形式的 `provider_env_allowed` 白名單：`GOOGLE_CLOUD_PROJECT`、`GOOGLE_CLOUD_LOCATION`、`GOOGLE_APPLICATION_CREDENTIALS`（wrapper 固定設值，不由 owner 填路徑）、`GOOGLE_CLOUD_API_KEY`（只由 key 檔供應）。 | 同左四個檔案；pi 的 `auth.json` 也可為 provider 存 `env` 覆寫（`CHANGELOG`「Provider-scoped API key environments」），容器內不採用（避免讀 `~/.pi/agent/auth.json`）。 | 不適用 |
| project／location 設定方式 | **環境變數**：`GOOGLE_CLOUD_PROJECT`（或 `GCLOUD_PROJECT`）、`GOOGLE_CLOUD_LOCATION`；缺 project 或 location 時拋 `Vertex AI requires a project ID…`／`requires a location…`（僅 ADC／服務帳號路徑；API key 路徑不需要）。程式選項 `options.project`／`options.location` 為 SDK 用，CLI 無對應旗標。location 進 `baseUrl` 的 `{location}` 樣板。 | `api/google-vertex.js:339-353`、`:305-315`（`{location}` 樣板由 SDK 展開）。 | 不適用 |

1.3.0 與 1.4.0 差異（能從套件資料判斷者）：`@google/genai` 皆 2.21.0；Vertex 相關程式碼的差異在 CHANGELOG 1.4.0 節只有「Vertex OAuth token refresh 暫時性失敗納入自動重試」一項，認證與 provider 字串無變動；1.4.0 新增 `--model` 在多 provider 同模型時優先選有憑證者（`--provider` 仍建議明確指定）。**需在 1.3.0 上複核**：(i) `google-vertex.json` 含 `gemini-4-argon`；(ii) `--provider` 必須搭配 `--model` 的行為；(iii) API key 路徑下 `{location}` 樣板的預設端點（1.4.0：`resolveCustomBaseUrl` 對含 `{location}` 的 baseUrl 回 undefined，由 SDK 使用預設 express 端點）。

**1.3.0 複核結果（2026-10-26，WP9 離線複核；取代上段「需在 1.3.0 上複核」）**：來源為 `docker/harness/package-lock.json` 鎖定的 npm tarball（自既有 npm cache 唯讀取得，擷取前以 lock 的 SHA-512 integrity 驗證；`pi-ai`／`pi-coding-agent` 1.3.0、`@google/genai` 2.21.0）。未執行 pi CLI、未呼叫模型、未用真憑證。三項皆成立：(i) 1.3.0 的 `dist/providers/data/google-vertex.json` 含 provider `google-vertex` 與 `chat:gemini-4-argon`（id `gemini-4-argon`）；(ii) `dist/cli/args.js` 的 `parseArgs` 接受 `--provider google-vertex --model gemini-4-argon`，同版 `docs/cli.md`／`dist/main.js` 規定 `--provider` 必須搭配 `--model`；(iii) `resolveCustomBaseUrl` 遇 `{location}` 樣板回 `undefined`，由 SDK 用預設端點。express API key 走 `GOOGLE_CLOUD_API_KEY`（`createClientWithApiKey` 傳 `vertexai: true`、`apiVersion: v1`，不需 project／location）；服務帳號走 `GOOGLE_APPLICATION_CREDENTIALS`＋project＋location。上游檔案逐 byte 快照與重核方法：`crates/thala-daemon/tests/fixtures/pi-1.3.0/README.md`，測試入口 `cargo test -p thala-daemon --test m5_pi_vertex`（F-VTX1、F-VTX5）。真 Vertex 呼叫、實際端點、IAM／配額與容器驗收由 WP18 執行。

## SP3 copilot 非互動旗標與憑證形式（WP11 首步）

來源：規格 §9.5 第 1 點。範圍：只用 `--version`、`--help` 類免費命令；owner 啟用前不得送付費 prompt。

**WP11 寫回的裁決（2026-10-27，第 36 輪審查 #5；以下取代本節下方表格中的原提案）**：
1. **鎖版 `@github/copilot` 1.0.92**：`docker/harness/package.json`、`package-lock.json`（根與 `node_modules/@github/copilot`、`@github/copilot-linux-x64`）、`docker/versions.env` 與 `docker/Dockerfile` 的 `COPILOT_VERSION` 皆為 1.0.92，integrity 寫入 lock（`s11_12_copilot_image_dependency_is_pinned_to_sp3_version` 驗證）。理由：owner 的試跑模型 `mai-code-1.1-flash` 在 1.0.92 上可用（m5-owner-35，實測 `copilot -p … --model mai-code-1.1-flash` rc=0、0.25 premium）；1.0.59 只作本機參考版本。lock 的 integrity 取自 lock 檔本身；本包未重新下載 tarball 驗證，容器內 `npm ci` 的實際驗證由 WP18 執行。
2. **旗標（出貨表 `launch_argv`，已實作）**：`-p {prompt} --allow-all-tools --no-ask-user --no-auto-update --output-format json --no-custom-instructions --disable-builtin-mcps --secret-env-vars COPILOT_GITHUB_TOKEN --model {model}`；wrapper 另加 `--no-auto-update` 並設 `COPILOT_AUTO_UPDATE=false`。`--allow-all-tools` 只在容器隔離（M4 容器、job HOME、worktree 之外無寫入）下使用。`--output-format json` 的 JSONL 格式**仍未驗**。`copilot --help` 的逐項複核**未在本包執行**（owner guard 擋下免費命令，且不送付費 prompt）；目前旗標存在性以 m5-owner-35 在 1.0.92 上的實測為準，其餘旗標待 F-COP8（WP18）以 `copilot --help` 逐項複核。
3. **prompt 傳遞**：`-p` argv（m5-owner-32，記 §14.6 偏差）。wrapper 從 job HOME 讀 prompt 檔，只在最後 exec 時交給 `-p`，不寫 log。
4. **憑證形式**：沿用 owner 既有 copilot 登入（m5-owner-34），不另開 fine-grained PAT。交付檔為 job HOME 的 `copilot/token`（0600；`sync-creds --harness copilot` 只驗存在且非空）。wrapper 讀入後以環境變數 **`COPILOT_GITHUB_TOKEN`** 交付，不採 README 的 `GH_TOKEN`／`GITHUB_TOKEN`，並以 `--secret-env-vars COPILOT_GITHUB_TOKEN` 從子程序環境剝除與遮蔽輸出。`COPILOT_HOME` 指向 job HOME 內 `.copilot`，`GH_CONFIG_DIR` 指向每次新建的空目錄，不讀 owner 的 gh 設定。**`COPILOT_GITHUB_TOKEN` 被 1.0.92 採用只有 binary 字串證據，未實跑確認**（F-COP8）。
5. **identity 位置**：出貨表 `identity_pointer` 為 **null**（不可觀測 → `dispatch_enabled: false`，I-CP3）。程式保留候選指標 `assistant.message:/data/model`（`agents/copilot.rs` 的 `COPILOT_IDENTITY_POINTER`），只供測試與未來啟用時使用；**真 JSONL 是否有此路徑未驗**，啟用前須以 F-COP8 的實機輸出確認，才能把出貨表改為該值。
6. **不加 `--deny-tool`**：owner 的試跑在容器隔離內以 `--allow-all-tools` 執行。要搭 `--deny-tool` 須先在 1.0.92 上確認工具名稱清單，本包無法離線取得，憑空寫入只會造成假保護。縮小工具範圍的需求回報 owner，待 F-COP8 後再裁決是否補 deny 清單。
7. **停用訊息**：沿用下方表格的原文 `copilot is disabled by the owner ...`（exit 77）作為 `owner_disabled` 判定依據。

**本機實跑限制（保留原紀錄）**：本機 `copilot` 被 owner 的 guard 擋下——`~/.local/bin/copilot`（PATH 轉接）→ `~/.nvm/versions/node/v22.20.0/bin/copilot`（guard 腳本，2026-10-06 owner 加，註解「本月停用 copilot。cortex job、測試、非互動的自動呼叫一律拒絕」）→ 真入口 `copilot.cortex-guard-real`。
`copilot --version` 與 `copilot --help` 在非互動 shell 下都**只**輸出下列訊息並以 **exit 77** 結束；依 owner 的停用，本 spike **未**繞過 guard（未直接執行 `copilot.cortex-guard-real` 或 `/usr/bin/copilot`）。這兩次被擋的呼叫已被 guard 追加到 `~/.agents/logs/copilot-blocked.log`（兩列，`blocked=non-interactive`）。
help／版本改以**靜態讀取已安裝套件**（`@github/copilot` 1.0.59 的 `README.md`、`app.js` 內的 commander 選項定義）取得，**不是 `--help` 輸出本身**，旗標說明文字為套件內原文；WP11 首步須在可執行環境（owner 啟用後或互動終端機）以 `copilot --help` 複核。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 非互動旗標 | `-p, --prompt <text>`：Execute a prompt in non-interactive mode (exits after completion)；`-s, --silent`：Output only the agent response (no stats), useful for scripting with -p；**`--allow-all-tools`**（env `COPILOT_ALLOW_ALL`）：Allow all tools to run automatically without confirmation; **required for non-interactive mode**；`--no-ask-user`：Disable the ask_user tool；`--output-format <text\|json>`：'json' (JSONL, one JSON object per line)；`--no-auto-update`：Disable downloading CLI update automatically；`--no-custom-instructions`；`--model <model>`；`--effort/--reasoning-effort <level>`；`--allow-tool/--deny-tool/--available-tools/--excluded-tools [tools...]`；`--allow-url/--deny-url`；`--disable-builtin-mcps`；`--secret-env-vars [vars...]`（值從 shell／MCP 環境剝除並於輸出遮蔽）；`--log-dir <dir>`、`--config-dir <dir>`（deprecated，改用環境變數 **`COPILOT_HOME`**）；`--share [path]`（非互動結束後寫 markdown）；`--max-autopilot-continues <count>`（預設 5）；`--add-dir`、`--allow-all-paths`。**原提案 launch argv**（已由上方裁決 2 取代，實作值見 `copilot.json`）：`copilot -p <prompt> --allow-all-tools --no-ask-user --no-auto-update --output-format json --no-custom-instructions --disable-builtin-mcps --model mai-code-1.1-flash`（r7b：m5-owner-35 改模型；原稿寫 gpt-5.4），`COPILOT_HOME=<job HOME 內路徑>`；`--allow-all-tools` 在容器隔離下才可接受；不搭 `--deny-tool`（上方裁決 6）。 | 套件內 `app.js` 的 `.option("-p, --prompt <text>", …)` 等（靜態讀取）；`README.md`。 | 不適用 |
| discovery 命令與停用訊息原文 | 停用訊息原文（owner guard，已實測）：`copilot is disabled by the owner for this month (blocked: non-interactive)`，exit code **77**（`blocked` 值依情境為 `pytest`／`cortex-env`／`probe`／`non-interactive`；guard 在 `PSC_*` 環境、`PYTEST_CURRENT_TEST` 設定、參數含 `Respond with OK only.`、stdin 與 stdout 皆非 tty 時觸發）。**含意**：連 `--version`／`--help` 在非互動 shell 都被擋，因此 `copilot.json` 的 discovery 不能依賴「執行 copilot 取版本」；F-COP2 的 `owner_disabled` 判定應比對此訊息前綴 `copilot is disabled by the owner` 並接受 exit 77。**免費 discovery 命令**：套件內沒有找到 `models` 之類的子命令（commander 無 `.command` 子命令定義可確認）；`--version`、`--help` 為唯一已知免費命令，但未能實跑確認其輸出格式，**待 owner 啟用後或互動終端機實跑**。隱藏旗標 `--print-debug-info`（Print CLI version, terminal capabilities…, then exit）可能可用於版本，未驗。 | 實跑：`copilot --version`／`copilot --help` → 上述訊息、exit 77；guard 腳本內容（唯讀檢視）；`~/.agents/logs/copilot-blocked.log`。 | 不適用 |
| prompt 傳遞方式（stdin 或檔案） | 靜態證據只有 **`-p/--prompt <text>` 以 argv 傳遞**；未見 `--prompt-file`、未確認 stdin 是否被讀取（help 文字沒有 stdin 說明）。**含意**：prompt 會進 argv（行程列表可見）；若 owner 不接受，需實測 `-p -` 或 stdin 管線——**需實跑才能取得，未執行**。→ 已由 m5-owner-32 接受 `-p` argv（上方裁決 3）。容器內 argv 對同容器他 UID 可見性受 `/proc` hidepid 與 UID 隔離約束（M4），WP11 需評估。 | 同上。 | 不適用 |
| model 可觀測位置、憑證檔形式、鎖版 | **model**：`--model <model>` 指定；非互動 `--output-format json`（JSONL）預期含模型與 usage，**格式未驗**；`--share` 的 markdown 與 `--log-dir`（預設 `~/.copilot/logs/`）亦可能含模型，未驗。`COPILOT_MODEL` 環境變數存在（字串證據）。**憑證**：README 明載 fine-grained PAT（權限 "Copilot Requests"）經環境變數 **`GH_TOKEN` 或 `GITHUB_TOKEN`**（依序優先）；binary 另見 `COPILOT_GITHUB_TOKEN`；OAuth `/login` 的儲存形式（`~/.copilot/` 內檔案或 keychain）**未驗**；`--no-auto-login`（隱藏）停用「已存 OAuth token 與 gh CLI」的自動偵測，建議容器內使用，避免讀 owner 的 gh 設定。→ Q-E7(a) 的 PAT 方案**被 README 支持**；wrapper 應從 job HOME 的 0600 檔讀 token 並以 `COPILOT_GITHUB_TOKEN`（或 `GH_TOKEN`）設環境變數，不寫 argv；`--secret-env-vars` 建議列出該變數名。**鎖版**：本機 `@github/copilot` **1.0.59**（規格參考版本；`/usr/lib/node_modules/@github/copilot` 另有一份舊的 0.0.330，不要用）；原提案鎖 **1.0.59**（已由上方裁決 1 取代）並在 `package-lock.json` 記 integrity（由 `npm ci` 取得時填入；本 spike 未連網取 registry integrity）；`--no-auto-update` 與 `COPILOT_AUTO_UPDATE` 關閉自動更新。 | `README.md` 的 PAT 段；`app.js` 選項與環境變數名字串；`package.json` version 1.0.59。 | 不適用 |

## SP4 GitHub 304 與條件請求（WP15，T1 前完成）

**2026-10-26 已實測。** token：owner 既有 gh 登入（m5-owner-33 修訂 §11.1 第 1 點，不另開 fine-grained 唯讀 PAT）；全部只發 GET（`gh api`），未寫任何 GitHub 物件。

來源：規格 §11.1 第 3 點（SP4）。範圍：首次 200＋ETag、第二次 304 重用 snapshot（只適用 `pr:`／`provider:github` key）；304 是否計入 rate limit（D-23）。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 首次 200 與 ETag | **已驗證**：`GET repos/<owner>/<repo>/pulls/6` 回 `200 OK` 與強 ETag；`GET repos/<owner>/<repo>` 回 `200 OK` 與弱 ETag（`W/"…"`） | `gh api -i <path>` 首行與 `etag:` 標頭 | 不適用（forge 只發 GET） |
| 第二次 304 重用 snapshot | **已驗證**：帶 `If-None-Match: <etag>` 兩個端點都回 `304 Not Modified`；弱 ETag 原樣回送即可 | `gh api -i -H "If-None-Match: <etag>" <path>` | 不適用 |
| 304 是否計入 rate limit（D-23） | **不計入**：連續 5 次 304 前後 `rate_limit.resources.core.used` 不變（73→73）；3 次 200 使 used 增加（73→77，含 1 次期間外部請求）；`rate_limit` 端點本身不計 | `gh api rate_limit -q .resources.core.used` 前後比對；`X-Ratelimit-Limit: 5000`、`X-Ratelimit-Resource: core` | 不適用 |
| issue key 條件請求 | 依 r6 規格第 5 點，issue key **不做**條件請求（照常 200）；`GET …/issues/<n>` 回 200 並帶 ETag，未使用 | `gh api -i repos/<owner>/<repo>/issues/7` | 不適用 |
| budget 耗盡時的相依 step 行為 | 屬 Thala 行為，由 WP15 的 F-GHR5（`hourly_request_limit` 調到極小）驗收，不在 spike 範圍 | — | — |
| secondary rate limit | 本次小量（<20 次）未觸發；等待建議沿用 retry-after（§11.1、F-THR5），T0 以 ≤20 次／小時小量再驗後回寫 §16 | — | — |

## SP5 host 外連紀錄工具與版本（WP8）

來源：規格 §9.3 第 1 點。範圍：容器 network namespace 對外介面（bridge／veth）上的 conntrack 與 SNI 收集工具與版本。

方法：只讀檢查，未改任何設定、未用 sudo、未安裝套件。環境：WSL2，核心 `6.6.87.2-microsoft-standard-WSL2`，docker 28.4.0（原生於 WSL 的 Ubuntu 24.04，overlay2）。

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| 採用的收集工具與版本 | **2026-10-22 更新：依 m5-owner-30 已以 sudo 安裝 conntrack v1.4.8、tcpdump 4.99.4；擷取於試跑期間以 sudo 執行，限 docker0／eth0。** 原調查（安裝前）：**核心能力具備，工具與權限缺**：(1) conntrack：核心 `CONFIG_NF_CONNTRACK=y`（內建）、`CONFIG_NF_CONNTRACK_EVENTS=y`、`CONFIG_NF_CONNTRACK_PROCFS=y`、`CONFIG_NETFILTER_NETLINK=y`，`/proc/modules` 載入 `nf_conntrack_netlink`、`xt_conntrack`、`br_netfilter`、`bridge`；`nf_conntrack_events=2`（自動啟用事件）、`nf_conntrack_count=87`。**但**：`/proc/net/nf_conntrack` 權限 `-r--r----- root root`，一般使用者讀取 `Permission denied`；`conntrack`（conntrack-tools）**未安裝**。(2) `tcpdump`／`tshark`／`dumpcap` **未安裝**；`nft`、`iptables`、`ss` 已安裝。(3) 推薦：`conntrack -E -e NEW,DESTROY`（conntrack-tools 套件，經 netlink 收事件，需 `CAP_NET_ADMIN`＝root／sudo）取 TCP／UDP 五元組事件；SNI 與 DNS 查詢名用 `tcpdump -i <bridge> -n -w`（或 `tshark -Y 'tls.handshake.extensions_server_name'`）取 ClientHello 與 UDP/TCP 53（需 `CAP_NET_RAW`；`getcap` 對未安裝的 tcpdump 無資料，Ubuntu 套件預設不給檔案 capability，須 root 或 `setcap cap_net_raw,cap_net_admin+eip`）。工具版本待 owner 安裝後以 `conntrack --version`／`tcpdump --version` 記錄於 `EgressCaptureSession.session`。若只能裝一個：conntrack 提供 UDP 443／短連線覆蓋（滿足 F-EGR8 的「抓得到」），SNI 靠 tcpdump。 | `uname -r`；`/proc/config.gz` 的 `CONFIG_NF_CONNTRACK*`；`/proc/modules`；`ls -l /proc/net/nf_conntrack`；`cat /proc/sys/net/netfilter/nf_conntrack_{count,events}`；`which conntrack tcpdump tshark nft iptables ss`。`sudo -n true` 回傳成功（本帳號有免密 sudo），**但本 spike 依規定未使用 sudo 做任何動作**。 | 不適用 |
| 對外介面（bridge 或 veth）的選擇 | 預設 docker 網路只有 `bridge`（名稱 **`docker0`**，`172.17.0.0/16`，目前 `DOWN`／NO-CARRIER，因無容器在跑）、`host`、`none`；`docker network ls` 另無自訂網路。**建議在 `docker0`（bridge 層）擷取**，不在每個 `veth*`（容器重建會變名）；若 Thala 改用自訂 bridge 網路（`br-<id>`），`egress-capture.sh` 應以 `docker network inspect <net> --format '{{index .Options "com.docker.network.bridge.name"}}'`（無自訂名則 `br-` ＋ 網路 id 前 12 碼）動態取名。`docker0` 在 bridge 上所有容器 egress 都經過，且在 NAT（MASQUERADE）前，可看到容器源位址（172.17.x.x），利於對 job 歸因。`tcpdump -i any` 會重複計數，不用。WSL2 核心有 `bridge`、`br_netfilter`，bridge 層過濾可用。 | `ip -br link`（`lo`、`eth0`、`docker0 DOWN`）；`docker network inspect bridge`（bridge.name＝`docker0`）；`docker network ls`。 | 不適用 |
| TCP／UDP 與 DNS 覆蓋範圍 | **TCP／UDP 全部**：conntrack 事件涵蓋所有經 NAT 的流（含 UDP 443）。**QUIC（HTTP/3）可觀測範圍**：conntrack 只看到 UDP 443 的五元組與時間，**看不到 SNI**（QUIC Initial 封包的 TLS ClientHello 加密在 QUIC 金鑰下，tcpdump 單獨無法解出名稱；tshark 若能由 Initial 封包推導金鑰可解，但依賴版本，未驗）。因此對 QUIC：以「目的 IP 反查／與同時段 DNS 查詢名對應」為主，SNI 比對對 QUIC 只能標記 `sni=unknown`、`proto=udp`；規格白名單判定對 `udp/443` 不得因無 SNI 而放行，應落 `egress_verdict` 的「無法歸因」類別（或在容器內禁用 QUIC：codex／claude／pi 的 HTTP 客戶端為 Node／Rust TCP TLS，通常不使用 QUIC，由 F-EGR8 的 UDP 443 假場次驗取樣能力）。**DNS**：容器預設經 docker 內嵌 DNS（`127.0.0.11`）轉發，容器端到 `127.0.0.11` 的流量在容器 netns 內、不上 `docker0`；dockerd 對上游的查詢出現在 host 的 `eth0`（不是 `docker0`）。→ DNS 名要在 **host `eth0`（或 dockerd 對外介面）** 另開一條過濾（UDP/TCP 53，來源為 host），或在容器 netns 內擷取；單看 `docker0` 只能看到非內嵌 DNS（直接送 8.8.8.8 等）的查詢。規格 §9.3 第 1 點 (c)「經 dockerd 往上游的 DNS 查詢名」須據此在 host 對外介面收。 | 對 conntrack／QUIC／DNS 的行為說明為協定與 docker 網路模型的一般知識，**未在本機實測**（無 root 無法開擷取）；`docker0` 與核心能力為實測。 | 不適用 |

**建議作法**：`thala-ctl.d/egress-capture.sh` 以 sudo 在 host 執行兩條並行擷取：`conntrack -E -e NEW,DESTROY`（輸出到 jsonl，欄位轉五元組與時間），以及 `tcpdump -i docker0`（TLS ClientHello／TCP 53／UDP 53 的 BPF 過濾，只存 SNI 與查詢名，不存 payload）加 `tcpdump -i eth0 'port 53'`（dockerd 上游 DNS）。啟動時記錄工具版本與核心版本。
**需要 owner 提供的 host 權限**：(1) 安裝 `conntrack`（conntrack-tools）與 `tcpdump`（`apt install conntrack tcpdump`）；(2) 允許執行這兩個命令的 root 權限（現況有免密 sudo，可用；若要收斂，建議 sudoers 只放行 `egress-capture.sh` 固定路徑與固定參數）；(3) 確認 owner 同意在 host 對 `docker0` 與 `eth0` 擷取（隱私範圍：只存五元組、SNI、查詢名）。
**Q-E6 結論**：host 端 conntrack＋SNI／DNS 作為必要證據**可行**，限制為 QUIC 無 SNI（見上）與 DNS 需另收 host 對外介面；不需要改回 (b)，但須在報告寫明這兩點。

## SP6 JEV 端點、usage 形狀與 curl 執行期（WP14）

來源：規格 §10.5 第 5～6 點（JEV 實作）與 §4.14。範圍：`JEV_ENDPOINT_PATHS` 定稿、回覆 usage 的欄位形狀、
`question_revision` 對照版本、`curl` 是否需在執行期 stage、旗標支援。

方法：(a) `docker run --rm --network none --entrypoint curl thala-ci-test:local-wp14 …`（唯一本機 `thala-*` 映像，沒有 `--privileged`、沒有掛載 socket／HOME）；(b) 讀 repo `scripts/jev-complexity.py`、編排者 `jev-router.py`（只讀 request 形狀；未讀任何金鑰檔）與 TypeSafe 公開文件（`llms.txt`、`api/system-one.md`、`api/errors.md`、`primitives.md`、`models.md`）；實際回覆形狀另以編排者本機 `m4/metrics/jev-decisions.jsonl`（168 列，皆為過去呼叫的紀錄，只含答案與 usage，無金鑰）核對；(c) 未做真呼叫。

### (a) curl 執行期

| 項目 | 結論 | 證據 | 備註 |
|---|---|---|---|
| curl 是否在執行期 stage、版本 | **有**。`docker/Dockerfile:77` 在 `runtime-base` 以 apt 安裝 `curl`（`prod`、`ci-release`、`ci-test` 皆 `FROM runtime-base`，故同一份 curl）；不需改 Dockerfile（與規格 §附錄 r6 核對一致）。映像內 `curl 8.5.0`（Ubuntu 24.04 `8.5.0-2ubuntu10.13`），libcurl/8.5.0、OpenSSL 3.0.13、nghttp2 1.59.0。Dockerfile 對 curl **沒有 apt 版本 pin**（只 pin `ca-certificates`），版本由 `UBUNTU_SNAPSHOT` 決定。限制：本機只有 `thala-ci-test:local-wp14`（CI 映像），**沒有 `prod` 映像可驗**；結論基於共同的 `runtime-base`，prod 映像建出後應重跑 `curl --version`。 | `docker image ls 'thala-*'`（僅 `thala-ci-test local-wp14`）；`curl --version`；Dockerfile `:46,:77,:202,:227,:250`。 | 建議：在 `runtime-base` 把 curl 版本也 pin（或 WP14 測試斷言 `curl --version` 前綴 `curl 8.5.`）。 |
| 規格列出旗標是否存在 | `curl --help all` 全部存在（8.5.0）：`-K/--config`（`-K -` 讀 stdin）、`--proto`、`--proto-redir`、`--max-redirs`、`-w/--write-out`、`-q/--disable`、`--proxy`、`--proxytunnel`、`--no-progress-meter`、`--max-time`、`--connect-timeout`、`--data-binary`，以及要「不得出現」的 `--noproxy`、`--preproxy`、`--connect-to`、`--resolve`、`--unix-socket`（亦存在，故 F-JPX4 的 lint 禁用清單有實意）。 | `--help all`（259 行）逐項 grep。 | |
| 完整 argv 與 `-w` 變數 | 用規格 §10.5 第 5 點的 argv（`-q --proxy http://127.0.0.1:39443 --proxytunnel --proto =https --proto-redir =https --max-redirs 0 --no-progress-meter --max-time 3 --connect-timeout 2 -K - -w '%{local_ip}:%{local_port} %{http_connect} %{http_code}' --data-binary @/dev/null`，stdin 為 `header = "Authorization: Bearer <假值>"`）對無人監聽的 127.0.0.1:39443 實跑：**所有旗標與 `-w` 變數被接受**（`local_ip`、`local_port`、`http_connect`、`http_code` 無未知變數警告），連線失敗時 `-w` 輸出為 `:0 000 000`、exit code **7**。→ daemon 解析 `-w` 時須接受**空 local_ip、port 0、http_connect `000`** 並對應 `TransportError`；`http_connect` 在 CONNECT 成功時才是 200（本 spike 沒有可連的代理，未實測成功值）。 | 實跑輸出：`:0 000 000`、`curl: (7) Failed to connect to 127.0.0.1 port 39443 after 0 ms`、rc=7。 | |
| `--proto =https`／`-q` | `--proto =https` 對 `http://` URL 立即拒絕：`curl: (1) Protocol "http" not supported or disabled in libcurl`（exit 1，不連網）。`-q` 為規格要求的**第一個參數**：8.5.0 接受；放在非首位時不報錯（只是 curl 的規則為「必須是第一個參數才生效」），所以 `jev.rs` 的 lint 須檢查 `-q` 位於 argv[0]。 | 實跑。 | |
| **`--unix-socket` 與 `--proxy` 的組合** | **不可組合成「經 Unix socket 的 HTTP 代理」**。8.5.0 同時給 `--unix-socket /nonexistent.sock --proxy http://127.0.0.1:39443 --proxytunnel https://example.invalid/` 時，curl 的 verbose 顯示 `Trying /nonexistent.sock:0… Immediate connect fail for /nonexistent.sock`——它把 unix socket 當作**目標主機連線**，`--proxy` 被忽略（不走代理、不做 CONNECT）。含意：(1) 若代理要改走 Unix socket，curl 8.5.0 做不到，需 TCP loopback（目前設計）或換 curl ≥ 8.? 的新語法（`--proxy` 的 `http+unix://`，8.5.0 不支援，未驗更高版本）；(2) 反向地，`--unix-socket` 出現在 argv 會**讓代理失效**，是繞過代理的一條路，因此規格 argv 禁用它（F-JPX4）是必要的、不是多餘。 | 實跑 `curl -v --unix-socket … --proxy …`；對照單獨 `--unix-socket` 的錯誤（`Failed to connect to localhost port 80`）。 | |

### (b) JEV System One schema

| 項目 | 結論 | 證據（命令與輸出摘要） | 覆寫是否可被 agent 繞過 |
|---|---|---|---|
| JEV endpoint path 定稿 | **`JEV_ENDPOINT_PATHS = ["/v1/systemone"]`**，host `api.typesafe.ai`（與規格暫定值、`scripts/jev-complexity.py:23` 相同）。只此一個：`POST /v1/systemone`。`GET /v1/models`（列模型）存在但 shadow 不需要，**不要加入白名單**；`/openapi.json` 同理。方法固定 POST、`Content-Type: application/json`、`Authorization: Bearer <key>`；`multipart/form-data` 與 `TypeSafe-Danger-Zone-Images`／`-Long-Context` 標頭不使用（shadow body 只有文字與整數）。 | `docs.typesafe.ai/api/system-one.md`：`POST https://api.typesafe.ai/v1/systemone`；`jev-complexity.py:23`、`jev-router.py` 的 `ENDPOINT`。 | 不適用 |
| request 形狀 | `{"model": "<name or alias>", "state": <string\|object\|array>, "questions": {"<自取名>": <question>, …}}`，三欄必填；`questions` 至少 1 個、文件未載最大數。question 變體：`noul`（`type`、`instructions`、可選 `criteria:{"true":…,"false":…}`）、`choice`（`type`、必填 `criteria` 物件 1～255 項、`instructions`）、`score`（`type`、必填 `criteria` **陣列 1～10 項，位置＝分數，從 0 起**、`instructions`）、`box`（需圖片，不用）。`instructions` 可為字串／物件／陣列／null。model 建議沿用 `jev-latest`（規格 §10.5 第 5 點；目前指向 `jev-1.13.0`，`jev-preview`＝`jev-1.14.0`）。上限：body ≤ 32 MiB、context 每請求 64k／每題 32k tokens（預設）；shadow body ≤ 8 KiB 遠低於上限。 | 同左頁、`api/errors.md`、`models.md`；`jev-complexity.py`／`jev-router.py` 皆送 `{"model":"jev-latest","state":{…},"questions":{name:{type,instructions,criteria}}}`。 | 不適用 |
| response／usage 欄位形狀 | 200 回 `{"model": "<實際模型>", "answers": {"<題名>": …}, "usage": {"input_tokens": <int>, "output_tokens": <int>}}`。`model` 可能與 alias 不同（實測紀錄出現 `jev-1.13.0`、`jev-1.14.0`；請求 `jev-latest`）→ **記錄回覆的 `model` 作為版本證據**。`usage` 恰兩個整數欄位，168 筆實測紀錄全為 `{"input_tokens","output_tokens"}`（例：`2818`／`126`）。answer 變體：`noul` → `{"type":"noul","noul":<0..1>}`（無 confidence）；`choice` → `{"type":"choice","choice":"<key>","confidence":<0..1>,"probabilities":{…}}`；`score` → `{"type":"score","score":<機率加權數值，可介於兩級之間>,"confidence":<0..1>,"legend":{…},"probabilities":{…}}`。錯誤：400（規則違反／context 超限 `max_tokens_exceeded`）、401、413、415、422（`detail[]`）、429（超限）、529（過載）；文件**未載 `Retry-After`**，退避由 daemon 自行（規格已定 60 秒）；舊腳本對 429／529 指數退避。 | `api/system-one.md` 的 `SystemOneResponse`；`api/errors.md`；`m4/metrics/jev-decisions.jsonl` 的 `usage`／`model` 欄位統計。 | 不適用 |
| 計價（供 §10.5 第 6 點） | **只計 input tokens**：$42 / Btok＝每 token $0.000000042；output 免費（文件載 currently free）。`cost_micros ＝ input_tokens × 0.042`（微美元；每千 input token ＝ 42 micros）。實例：2818 token ≈ 118 micros。`per_call_upper_bound_micros`：以 8 KiB body ＋固定題目文字估 ≤ 約 4k input tokens → ≈ 170 micros；建議暫定 **300 micros**（留一倍餘裕），並由 WP14 以實測 usage 校正；理論硬上限（64k context 全滿）為 2688 micros。價格表欄位須允許小數 → 以 `micros_per_1k_input = 42`、`per_output = 0` 表示。 | `models.md` Pricing；上列 usage 範例。 | 不適用 |
| 四個決策點建議題型 | 外送 body（`JudgmentOutboundRecord`）整個作為 `state`（物件，只有列舉、整數、布林、價格表內模型 id）；題目文字與 criteria 為程式內凍結常數、屬 `question_revision` 的一部分。建議：<br>① `agent_model_selection` → **choice**：`criteria` 鍵＝`"<harness>:<model>"`（來自 `eligible`，≤255），instructions 固定：「依 persona 與可選模型，哪一個最適合擔任此角色」；比對 `agrees`＝choice 等於實際 selected（Thala 重算，不信任回覆）。<br>② `sizing_and_usage_forecast` → **score**，criteria 5 級陣列（0＝極小、1＝小、2＝中、3＝大、4＝極大；對應 task_class／criteria_count／touched_area_count 的規模），＋可選 **noul** `usage_over_budget`（「此工作的 token 用量是否會超過所選模型的典型 job」）；實際值於 job terminal 補列（規格已定）。<br>③ `cost_control_option_evaluation` → **choice**，鍵＝`"opt<i>"`（對應 `options` 序位，內含價格列舉），instructions：「在品質足夠前提下，哪一個選項成本最合理」。<br>④ `model_capability_evidence` → **noul** `first_review_pass`（「此 builder 的產出是否會在第一次 review 通過」），另 **score** `quality_level`（criteria 5 級＝quality 四項的總體水準）；預測值與 `first_review_pass`／`quality` 實際值本機比對。 | 規格 §4.11a `JudgmentOutboundRecord` 四變體、§10.3；`jev-router.py` 既有的 score＋noul 搭配用法；`primitives.md` 的選型指引（無序選項用 choice、有序用 score、是非用 noul；同 state 的題目放同一次請求）。 | 不適用 |
| `question_revision` 對照版本 | 建議值 **`m5-q-1`**，內容＝「四個決策點 → 題型／題名／criteria 文字／instructions」的凍結表（上一列）加 `model="jev-latest"` 的**別名**說明；同時另記每次回覆的實際 `model`（`jev-1.13.0` 等），因 alias 會移動。`question_revision` 與 `judgment_outbound_revision`（`m5-outbound-1`）必須在凍結檔內，試跑中不得改；改題目＝改 revision，新舊資料不混算。建議把 `model` 在試跑期間改為**具體版本 id**（如 `jev-1.13.0`）以免 alias 在試跑中途移到 `jev-1.14.0`（owner 需決定；若維持 `jev-latest`，報表需依回覆 `model` 分群）。 | `models.md`（alias 說明）；`jev-decisions.jsonl` 內 `model` 同時出現 `jev-1.13.0` 與 `jev-1.14.0`。 | 不適用 |

### (c) 最小真呼叫（2026-10-22 已執行，owner 核可 m5-owner-28：上限 0.001 美元）

- 呼叫 1 次（下方 payload），curl `-q -K -`（金鑰只經 stdin）、`--proto =https`、`--max-redirs 0`，未經代理（代理由 WP14 實作）。
- 結果：HTTP 200；`-w` 輸出 `<local_ip>:<port> 104.18.25.46:443 200`；回覆頂層鍵 `model`、`usage`、`answers`。
- `model` 回 `jev-1.14.0`（請求為 `jev-latest`）；依 m5-owner-29 試跑維持 `jev-latest`，報表依回覆 `model` 分群。
- `usage`：`{"input_tokens": 433, "output_tokens": 75}`（output 非零）。成本以 input 計 ≈ 18 micros（$0.000018），在上限內。
- `answers.pick`：`{"type": "choice", "choice": "codex:gpt-6.1-sol", "confidence": 0.88, "probabilities": {...}}`；`answers.usage_over_budget`：`{"type": "noul", "noul": 0.49}`。即 F-JPV5／F-JPV11 的預期形狀。

### (c-原規劃) 最小真呼叫

**待 owner 核可費用上限後執行（本輪未呼叫 TypeSafe API，未讀任何金鑰檔）。**
預估單次成本：< 200 input tokens ＝ < 10 micros（約 $0.00001）。建議核可上限：連續 3 次呼叫、總成本 < 100 micros。
要送的最小 payload（不含 repo 內容，僅示範用的假列舉）——對應 `agent_model_selection`：

```json
{
  "model": "jev-latest",
  "state": {"point": "agent_model_selection", "persona": "builder",
            "eligible": [{"harness": "codex", "model": "gpt-6.1-sol"}, {"harness": "pi", "model": "claude-haiku-5-5"}]},
  "questions": {
    "pick": {"type": "choice",
             "instructions": "Given the persona and the eligible models, which model fits the role best?",
             "criteria": {"codex:gpt-6.1-sol": "strong coding model", "pi:claude-haiku-5-5": "small fast model"}},
    "usage_over_budget": {"type": "noul", "instructions": "Is this job likely to use more tokens than a typical job?"}
  }
}
```

驗收：HTTP 200；`answers.pick.choice` 為兩個鍵之一；`answers.usage_over_budget.noul` 在 0..1；`usage` 含 `input_tokens`、`output_tokens` 兩整數；`model` 欄記錄；用規格 §10.5 第 5 點的 curl argv 經代理送（驗 `%{http_connect}` 成功值為 200，補上 (a) 未驗的成功路徑）。金鑰只經 stdin 的 `-K -` 傳入。
