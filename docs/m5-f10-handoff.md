# R105-F10：regen8 接線與驗收交接

交付狀態：目前只有 `98ed7016`（domain／store／共用 fixture 第一段）已 commit；其餘修改已留在指定 worktree，後續 commit 因平台將實際 Git index 掛為唯讀而失敗。完整候選不可用 `98ed7016` 代稱。`target/r105-f10-delivery/` 提供後續產品與規格兩段 patch、commit 訊息及驗證摘要，供編排者收割。

本批範圍為 RC 產品、host script、規格及隔離測試。正式凍結包、owner 批准、模型資格、容器量測及出關由編排者接續；此文件不代表 regen8 或部署已完成。

## 產品契約

- `MeasurementFreezeRecord` 在原頂層追加 optional `measurement_input`，Some 完整進原 freeze digest；None 序列化省略。原 43 欄、schema_version=1、SQL schema 6、migration、TABLES、schema_compat 及 release promotion 實作均不改。
- input 三角色與 required 非空、各自無重複；required 與 tier entries 鍵集合精確等於角色 union，每位 builder 都有不同 AgentModel 且較高 tier 的 reviewer。授權仍是 union 子集，並非授予整份名單。
- 授權初次／修訂／spawn／收窄及逐 job launch 交易重讀 active；執行、throttle、draft、finalize 拒絕 None／壞 input。歷史 reader 可讀 None。
- J13 的 ReadinessView 帶完整 freeze_digest；J14 核同份證據、config／input／有效 tier、profile、路由批准。MeasurementRoutes 的 subject_ref 為完整 freeze digest；J14 沿 owner 安裝入口信任邊界，不增加作者認證。T4 仍核作者與 evidence freeze 漂移。
- `trial freeze status --format json` 是供 host control 取得產品已驗 active 快照的入口。pair-run 比對 evidence 副本；control 僅支援 Claude，模型資格由資料角色與 tier 決定。
- report 的必要路由為 frozen required 加全部非 local job（含 Codex），外名單 job 另列 blocker；同模型、不同 harness 的 reviewer 在報表中揭露其共同底層模型限制。

## 凍結包端必改清單

以下是交接清單，**本批沒有修改凍結包目錄**。

| 責任位置 | 必要變更與驗收 |
|---|---|
| `inputs/measurement-input.json`、`inputs/daemon-policy.json` | 新增 authored input，政策 tier 由同一 input 生成；完整非 secret ApiProfileRecord 與共享 budget／reserve 同源。planners＝Claude Haiku／Sonnet；builders＝Claude Haiku、Copilot Flash、pi Haiku；reviewers＝Claude Sonnet、pi Sonnet；required 精確為五個複合鍵。pi Haiku Tier1、pi Sonnet Tier3。tier entries 變才給新 revision；相同 entries 不另造 revision。 |
| `build-freeze.py`、`recompute-draft.py` | Some 完整嵌入 freeze；保留原 43 欄名稱／型別／順序，只追加第 44 欄。tier_set_digest 仍為 entries digest。不得用 baseline price 覆蓋新價格；包絡、route ledger、p90、Claude 精確模型校準由本輪資料重算。 |
| `build-templates.py`、`generate.py`、`register-template-source.py` | 14 張模板與 14 份 source／REGISTRATION 全重綁新 freeze digest；11 cohort 的角色／fallback 不變。只改核准的兩個 coverage 路由：原 coverage-argon 改 pi Haiku，s9 第二 reviewer 改 pi Sonnet。manifest 明示兩段 review 順序。 |
| `validate-envelope.py`、`validate-templates.py`、`validate-package.py` | 讀 input／manifest，精確保護原 43 欄及唯一 optional 新鍵、56 列 command_map、原閾值、未授權模板欄位及 cohort 角色。正份量列都須由 union／profile 解釋，無 NoCopilot 跳列特例。 |
| `offline-validator/src/main.rs` | typed 讀 input，驗 shape、完整 freeze digest、entries digest、policy 精確等值；沿原 store 安裝 API。去掉 pi Haiku 禁令、固定價格日期與固定模型名單。13 張正式 RC driver 產出的 FI claim 經真正 submit 與修訂負例。 |
| `offline-validator/src/routes.rs` | builders／reviewers／planners、provider、容量及 route ledger 由 input／manifest／完整 profile 推導。去掉 owner_63_tiers、模型短字串判斷及所有 pi＝Vertex 假設。s9 先 derive 第一 review、補有效 review evidence，再 derive 第二 review；不能一次要求同時選兩位。 |
| `offline-validator/src/overlap.rs`、`main.rs` | `checks(freeze, input)` 與 `required_routes(input, jobs)` 接線同步，import MeasurementInputRecord；jobs／roots／UID／時間窗由完整五路由生成。保留 root、不同 UID、認證窗、target repo、窗內正長度重疊的全部負例。 |
| `prepare.py` | schema comparator 改為精確 43→44 契約，無 migration 放寬。從本輪 RC 重新抽六個完整函式（含簽章），同步 adapter import、checks 與 main 呼叫端。driver AST 抽取須一起包含 `_fi_models` 等實際依賴；Bundle shim 加 measurement_input／manifest。 |
| `closeout.py` | 六函式逐字相等斷言全部保留：required_routes、route_key、overlap_in_certified_window、isolated_overlap、concurrent_routes、covers。不得正規化、略過簽章或把 adapters_match 寫常數。pre-cargo-only 不可冒稱 typed PASS。 |
| `validate-driver.py` | 繼續攔截本輪 RC 真正 `_submit_claim` 的 13 張根 claim（INJ-01～10；INJ-04 三張、INJ-05 兩張），核 subset、freeze、target、retry 及 JEV context；不可手工補 JSON 冒充 driver 輸出。 |
| `offline-validator/src/signoffs.rs`、`owner-batch.sh`、`verify-owner-history.py` | 新增 MeasurementRoutes 批准，ref＝完整 freeze digest；原 17 列歷史不偽改，不再固定筆數／最後一筆 ID。authored input、內嵌 input 的 freeze、price、issues、signoffs 與同 digest 的 J13 一起進 owner commit。先 J13 內容證據，再 owner 作者核對，最後 J14；T4 作者缺口仍阻擋。 |
| `regenerate.py`、`run-offline.py`、`source-review.py` | 指向同一新 RC／target，重新做 typed 驗證、來源稽核與 adapter 接線；舊 PASS 失效。生成、owner、typed、runtime 各階段分別記錄。 |
| `render-docs.py`、`report-v8.py`、`index-artifacts.py`、PLAN／OWNER-BATCH 模板 | 從新資料產名單／tier／price／包絡／owner 待辦與 hash，索引 authored input 及內嵌快照。切換 current-contract 入口，停止 render 間接執行舊 compare-round7；歷史比較器封存，不能改寫歷史 PASS。 |

## pi、計價與 FI 操作細節

同一 Anthropic profile 覆蓋 `claude-haiku-5-5` 與 `claude-sonnet-5-5`，完整 endpoint／base_url／models／`key_file=pi/key`／unit／reserve／budget_version 由資料供應。兩模型共用一次 profile budget 與 Anthropic 併發；首選一列 `model=null, profile=anthropic` 的共享 KiloTokens，不能再疊精確列重複計量。所有 Claude 候選都需非零的精確模型校準與本輪 route p90。

`PriceRecord` 不變，只有單一費率及單一 cache-write 費率。依 owner 裁決，Haiku 使用 prompt > 100K 的保守上檔，低檔成本會高估；快取寫入採該上檔的一小時費率，亦保守涵蓋五分鐘寫入。分檔／快取期限分別計價留後續 RC。數值與來源日期放凍結包 price table，沿 owner 提供的 Anthropic 官方 API 價格來源，不放產品常數，不填缺價 0。

s9 第二 reviewer 是 pi Sonnet，與第一位 Claude Sonnet 同底層模型；owner 已接受。出關報告仍須揭露：僅 harness／額度池與 AgentModel 複合鍵不同，不是跨模型或跨服務故障獨立。

FI 一般路徑用資料指定的 Claude builder／Claude reviewer，INJ-05 主臂用 pi builder、對照臂仍為 Claude；此批不擴充任意情境的 harness 協定。manifest 可更換同一已支援 harness 的模型，必須留在角色名單且 tier 合格。INJ-02 的等待點已移到實際 Claude reviewer。INJ-05 的 Anthropic 主臂損壞 job-local `pi/workspace-id`，由未修改的 wrapper 設定驗證退出 78；Anthropic wrapper 原有 key 處理不會離線拒絕任意壞字串，不能套用 Vertex 壞 key 的假設。來源憑證、job key 與對照 job 保持有效；Vertex fixture 仍用其 job-local key 損壞負例。

## 相容性與未執行 gate

首次寫 F10 新鍵前，備份完整 DB／對應 binary 與證據，停止或更新全部連 DB 的舊 daemon／Core，包含 JEV provider worker。舊 worker 可能沿用已快取價格繼續呼叫，不能宣稱它 fail-closed。supersede 不會移除新鍵歷史；F10 前 binary 若必須使用，只能還原首次新鍵前完整備份或新 DB，不能稱同輪接續。此為 operator 前提，產品未新增 build 鎖或能力協商。

能讀 F10 且滿足既有相容／無 migration 契約的不同 source_tree build，仍可依 J23 熱升級／相容回滾；freeze、input、digest 及既有 cohort 不重置。固定 4cd050c6 decoder 的 Some／顯式 null 拒絕已有離線回歸；舊 daemon／JEV worker 實跑、Some 的 J23 容器正例、正式 typed regen／adapter 六函式同步、模型真資格／selected=observed、1800 秒並行窗及 T4 操作驗收由編排者執行。

本機有兩項平台限制須分開重跑：host 報表整合的 Unix monitor socket bind 回 EPERM；真 UID pool 的 ISO-7 launch 測試在本沙箱套用未映射 UID 回 EINVAL。不得把這些環境失敗記作 PASS；隔離 sampler 的兩項 ISO-12 凍結恢復測試另有通過證據。


## 責任位置、交付狀態與測試

| 設計責任 | commit／收割段 | 證據 |
|---|---|---|
| §3.1～3.4、§4：型別／digest／授權與安裝交易 | `98ed7016`；夾具補遷移在產品 patch | domain F10 4 項；store API 77 項；queue／window 8 項 |
| §5：J13／J14、包絡、throttle、admission | 產品 patch，待 commit | A/B 真 Core／launch／harvest 2 項；trial gate 130 項與 s18 7 項；preflight unit 13 項；throttle 19 項；Codex 6 項 |
| §5.2、§6～7：host control、配置、FI | 產品 patch，待 commit | pair-run 26 項；host ctl 35 項與 F10 host 5 項；driver 91 項；material 32 項（含 Anthropic 真 wrapper 負例） |
| §5.3：report／draft／required／簽註 | 產品 patch，待 commit | report 77 項（Unix socket 整合另列限制）；report unit 70 項；F10 五路由與共同底層模型揭露 unit |
| §3.6：共用執行 fixture | 產品 patch，待 commit | testkit 的 fake-freeze 2 項、T0 11 項；WP16 40 項；ISO-12 凍結恢復 2 項；舊 None golden 與固定舊 decoder |
| §3.7、§3.8、V8-F10、changelog | 規格 patch，待 commit | naming exact whitelist；Windows GNU daemon check；四個修改 crate 的 clippy `-D warnings`；操作前提與未執行 gate 如上 |

完整命令、原文結尾與略過項目見 `target/r105-f10-delivery/validation.txt`。全 workspace gates 依任務限制未執行。M5 產品量測路徑掃描（排除 cfg(test) 與測試夾具）：`files=38, matches=0`；SQL／release 相容性責任檔與起點相比沒有 diff。
