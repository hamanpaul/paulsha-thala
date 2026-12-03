# T0-04b 第七輪進度（R22）

- 開始：2026-11-13T17:18Z；三小時內停線。已核對本 worktree／分支與 R22 全文，初始乾淨。
- 目前狀態：R22 已完成；120 秒完整 smoke PASS，J20 certified、隔離違規 0，資源已清理。
- 本輪範圍：J20 依 job／attempt 的 store worktree 關聯要求摘要；新增三個具名 Rust regression、§4.15a 裁決紀錄；重建 rehearsal base／image 並完成 120 秒 smoke。
- 先補 regression 證明舊版誤拒無 worktree planner，再修產品。既有 M5 F-PAR6 fixture 補上真實 worktree 登記，不更動既有斷言或 M1～M4 測試。
- 不跑 1800 秒正式驗收、不 push、不操作正式部署；前輪紀錄保留於下方。

- 17:22Z：具名 R22 regression 已先紅後綠（舊版 planner 無 worktree 誤計 3 違規）；並行測試 18/18 通過，fmt check 通過，clippy 執行中。rehearsal 腳本新增只接受可重現前版的 CAS 更新，拒絕已 checkout／非生成分支，build clone 按 commit 分開保留。

- 17:24Z：native fmt check、thala-store＋thala-daemon test-support clippy 全過；m5_concurrency_queue 18/18、m5_store_api 91/91、m5_chd12 14/14 通過。workload 30/30、runtime 21/21、adapter 5/5、py_compile、bash -n 及 diff check 通過。腳本在本 worktree 內的拋棄式 repo 驗證建立／冪等／新 HEAD 重建／保留舊 clone／拒絕 checkout／拒絕外來 ref。

- 17:24Z：產品 commit `12e0320` 已提交。新 rehearsal base `4971fe70cacec55dafcc9c3390391e9678e9d10b`（parent=`12e0320`，tree=`67874cec12c9feaeeaead3ae1e8244d7e891ca46`）只加入四個 gate 檔，永不合入；image 正在 release 編譯。build clone 留在本 worktree 的 target 下。

- 17:31Z：image 的正式／test-support release binaries 與 Ubuntu snapshot 安裝完成，正在最後測試 fixture 編譯；無 build error。前輪失敗結果已另存 `target/m5-t0-04/smoke-before-r22.json`，保留比較基準。

- 17:32Z：rehearsal image build exit=0，ID=`sha256:cab155721bbb9a4e7810ced16bf06886a88cf88c3af7744876fc566eec986cde`，flavor／source tree inspect 核對通過。`t04-r22-smoke-01` 已完成 Runtime inspect、J2 fixture repo／skills／J14 freeze 與 seed gates 檢查，正在 120 秒實際並行視窗。

## 本輪交付結論（R22）

- 產品修正 commit：`12e032014a4064bd166e69cc7ef821d97f3525d2`。`load_parallel_windows` 讀取 worktrees 的 job／attempt 集合（包含已清理歷史），`window_view` 只對該集合要求摘要；每個 launched job 的 isolation probes 仍必驗。
- 修改六檔：`crates/thala-store/src/facts/m5.rs`、`crates/thala-store/tests/m5_concurrency_queue.rs`、`docker/tests/m5_t0_rehearsal_base.sh`、`docs/m5-spec.md`、`changelog.d/m5-t0-04.md`、`progress.md`。未修改 CHANGELOG.md、Dockerfile、runtime.py 或 M1～M4 測試期望。
- 三個具名 regression：`m5_r22_planner_without_worktree_window_can_be_certified`、`m5_r22_worktree_without_digest_window_remains_invalid`、`m5_r22_worktree_dirty_digest_window_remains_invalid`。stage 交叉反例驗證判定不依名稱；缺任一探針、洩漏、缺全部／部分摘要、髒摘要均維持拒絕。先紅的 planner 測試輸出保留於 `target/m5-t0-04/r22-red.log`。
- Native 驗證全過（cargo 均使用指定共用 CARGO_TARGET_DIR）：`cargo fmt --all -- --check`；`cargo clippy -p thala-store -p thala-daemon --features thala-daemon/test-support --all-targets -- -D warnings`；`cargo test -p thala-store --test m5_concurrency_queue` 18/18；`--test m5_store_api` 91/91；`--test m5_chd12` 14/14。曾誤把 m5_chd12 filter 指向 daemon，匹配 0 項，未列入驗證；實際採用 store 的 14 項。
- Python workload 30/30、runtime 21/21、adapter 5/5 全過，7 個 workload／runtime／adapter／acceptance Python 的 isolated py_compile 通過；`bash -n`、`git diff --check`、新增行秘密／路徑掃描通過。既有 M5 fixture 的未變更字串未改動。
- 腳本重建驗證：建立、同輸入冪等、新 HEAD 重建、保留舊 build clone、拒絕已 checkout 的 rehearsal 分支、拒絕非生成前版均通過。實際新 rehearsal base `4971fe70cacec55dafcc9c3390391e9678e9d10b` 的 parent 為 `12e0320`，只有四個 gate 相關新增檔；永不合入。image `thala-ci-test:t0-rehearsal`＝`sha256:cab155721bbb9a4e7810ced16bf06886a88cf88c3af7744876fc566eec986cde`，tree=`67874cec12c9feaeeaead3ae1e8244d7e891ca46`。
- 短跑命令：`python3 docker/tests/m5_t0_workload_acceptance.py --run-id t04-r22-smoke-01 --parallel-window-secs 120 --timeout-secs 420`，exit=0，elapsed=203.561 秒；結果 `target/m5-t0-04/smoke.json`，host 副本 `/tmp/thala-m5-t0-t04-r22-smoke-01/acceptance.json`。前輪結果保留於 `target/m5-t0-04/smoke-before-r22.json`。
- 實跑：四根 claim done；19 個 job terminal 且 collected；三 cohort 的 unit／integration gates 與四次正式 merge 完成；coverage 為 CrossValidation／coverage lane，兩份獨立 review 接受，closure=done，報表分母恰為三個 cohort。
- 正式 J20 CLI 回傳 148 秒視窗，min_concurrent_claims=3、certified=true、isolation_violations=0。Haiku／pi argon／實派 Sonnet 在產品時鐘有共同 5 秒區間，UID 分別為 24102／24200／24201。pi argon attempt 2 terminal/completed。
- 13 個 launched agent job 均有非空 localhost hosts 的正式 allowlist resolution（19 列含 6 個 machine gate）；shadow inputs=7、results=7、pending=0，結果均為 fake HTTP 503 的 http_error／unavailable 路徑，不宣稱成功 JEV answer。
- 本場 runtime 與四個 volume 均由 Runtime 逐一清理，cleanup=passed、failures=[]；主 agent 另按 smoke 登記的五個精確名稱唯讀 inspect，全部確認不存在。9 個 driver／fixture SHA-256 與交付版本逐一相符。未碰正式部署、未 sudo／prune／push／PR／merge／部署。
- 本包未完成項／需新增裁決：無。1800 秒正式驗收依指示未執行，交編排者獨立驗收；q／t 正式定稿、J13～J26 整合與 T1／T2 真實證據不在本包完成宣告中。

## 前輪進度（R21）

- 開始：2026-11-13T16:31Z；停線上限三小時。
- 已核對 R20／R21、前輪診斷與目前程式，工作分支正確且初始乾淨。
- 目前狀態：已修正並實跑 coverage／pi／allowlist／shadow；完整 smoke 在正式 J20 遇到本包外的契約缺口，依規則停線，部分交付。
- 本輪只跑短窗口 smoke；1800 秒正式驗收留給編排者。不 push、不碰正式部署。

- 16:45Z：rehearsal base 已建為 `450efd232b225c368e565f213cbc7d63b68ff6a4`，tree `a7b6a0fc0b25839460eee69271a79198f511a3e9`，僅加入四個 gate 相關檔；image 尚在下載 Ubuntu snapshot 套件。
- 已實作 coverage 正式 candidate-ref 授權／plan、done closure oracle、分段 fake job barrier、fake pi 憑證／budget、localhost allowlist、fake JEV curl 唯讀 bind 與正式 worker 設定；待容器 smoke 驗證。
- 既有 runtime regressions 此 checkout 實際為 19 項，第一輪全過；新增 transport mount／拒絕越界兩項後會再跑整套。
- 16:49Z：runtime regressions 21/21（既有 19＋新增 2）通過；workload 28/28 通過。coverage 開啟正式 `allowed_after_subscriptions`，否則即使有 pi 授權與 budget 也不會派 pi。
- shadow 採明示的 offline fake provider unavailable 路徑（HTTP 503、單次嘗試），由正式 worker 收斂；成功 answer 需要真實的 passed CONNECT 事件，這輪不偽造該事件，亦不將 unavailable 冒充 answer。
- 16:52Z：smoke-01 發現首次啟動已持久化 Vertex v1=0，後改同版 config 無法改寫 budget。正式 selection 顯示 pi 與 72000，但 DB v1 仍 0。修正採新 budget version v2；已補 regression。第一場診斷現場完整保存、四個 volumes／runtime 清理通過。smoke-02 重跑中。
- 另外把 T0 reviewer timeout 設為 3600，避免 coverage pi 提早啟動後等待正式 1800 秒視窗時撞到 image 預設的 1800 秒 reviewer timeout；不動正式 T1 設定。
- 16:55Z：smoke-02 已真正派出 pi argon，Haiku／pi／Sonnet 同時 launched；q oracle 卻把短命 machine gate job 也當作必須持續存活的 agent，故誤判視窗變動。修正只讀 build／review agents，並核對兩次觀測的共同 job／attempt／UID；最後仍回讀 terminal clocks。第二場 failure evidence 已保存，清理通過；smoke-03 正跑 120 秒。
- 收尾 oracle 已要求四根 claim 都 done、全部 job terminal 且已收集，shadow 分母／結果須跨多輪 worker polling 穩定；smoke.json 加入 driver／fixture SHA-256，與 image source tree 分列。
- 17:00Z：smoke-03 的 pi job 已跑完且模型／payload 正確，但因 fixture 回報 `skill_usage_reported=true`，與 pi 出貨表的 false 衝突，被正式 harvest 判為 output_invalid（`agent.rs:781`）。pi scenario 改為不宣稱 skill reporting；pi 改用完整 fake wrapper，移除跨 harness 共用的 `THALA_FAKE_AS=claude`，使正式來源核對辨識為 fake。第三場現場已保存，清理通過；smoke-04 重跑中。
- 17:06Z：smoke-04 的 pi reviewer 已 terminal/completed，coverage 兩份 review 都 accepted；尚缺收尾授權。Core 明確要求 form_ship_candidate，coverage 佔住 merge queue，後方 cohort-2／3 因而等待。保留 CrossValidation／兩份獨立 review／coverage lane，補齊 fixture 的正式 form_ship_candidate、merge、create_candidate_ref、delete_branch，plan 宣告 create/delete，final approval 僅回答 Core 顯示的問題。第四場現場與清理均通過；smoke-05 重跑中。


## 停線結論與實跑結果

第五場 `t04b-r21-smoke-05`（120 秒短窗口）產品事實已證明：

- 四個根 claim 都 `done`，所有 job terminal 且已收集；三 cohort 的 unit／integration gate 均完成，四次 merge（包含 coverage）皆由產品正式執行。
- coverage 是 CrossValidation／coverage lane，兩份獨立 review（Sonnet 與 pi argon）均接受；正式 cohort report 分母仍恰為三個 cohort。
- pi argon 真 job terminal/completed；不同 UID 的 Haiku／pi／兩個實派 Sonnet 有共同 5 秒產品時鐘區間（24201、24202、24102、24200）。這是 facts 讀回，不冒充 q／t 定稿 verdict。
- 每個已啟動 agent job 都有非空 hosts 的正式 allowlist resolution；shadow 正式 worker 已產生 7 inputs／7 results、pending=0。fake JEV 回 HTTP 503，結果為 unavailable，不算成功 answer。
- **完整 smoke 仍 FAIL**：正式 `trial parallel-window certify` 回傳時長 150 秒的視窗，`isolation_violations=4`、`certified=false`。不是通過的 J20，也不是 1800 秒正式驗收。

J20 缺口已由唯讀 facts 精確核對：38 筆隔離探針 attempts=denied、無 leaked／residue；隔離事故 0。恰有四個 planning job 位於正式視窗內、都有前後探針，但完全沒有 worktree_digests。`crates/thala-store/src/facts/m5.rs:2331`～`:2334` 將所有 launched job 納入 interval；`:2642`～`:2646` 對沒有摘要的 job 一律累計 violation，沒有無 worktree 的 planner 分支。缺的四筆正是 cohort-1／2／3 與 coverage 的 planner，各缺一筆要求，共四個 violation。完整列表與原始觀測在 `target/m5-t0-04/j20-diagnosis.json`；現場亦保留同份檔案。

依「裁決沒涵蓋就停線」與本包檔案邊界，沒有修改 Rust validator、沒有降低 J20／isolation 驗收、沒有補寫摘要或 SQL、沒有直接寫 Clean。此缺口在 R20／R21 尚未裁決。

編排者選項：

1. 建議由產品 owner 定義無 worktree planning job 的 J20 契約，修正 producer／validator 並新增具名回歸，再重建匹配 rehearsal image。
2. 另行裁決是否接受 T0 專用的正式 plan-review barrier，讓被認證的視窗避開 planning；須先核對其介入計數，這輪未實作此 workaround。

## 交付與驗證

- 主分支修改 12 檔：`m5_t0_adapter.py`、`m5_t0_workload.py`、`m5_t0_workload_acceptance.py`、`m5_t0_runtime.py`、`m5_t0_runtime_regressions.py`、`m5_t0_workload_regressions.py`、`m5_t0_rehearsal_base.sh`、fixtures 下的 `coverage-claim.json`／`harness.py`／`fake_jev_curl.py`、本檔、`changelog.d/m5-t0-04.md`。
- workload 30／runtime 21／adapter 5 項 regression 通過；runtime 此 checkout 原為 19 項，本輪加 2 項，沒有漏跑現存測試。8 個改動 Python 的 `python3 -I -m py_compile`、shell `bash -n`、`git diff --check` 與限定檔案秘密／路徑掃描通過。
- 無 Rust 原始碼變更，未跑 native Cargo gates；Docker build 已成功且以 cached rebuild 再驗 exit=0。
- rehearsal base：`450efd232b225c368e565f213cbc7d63b68ff6a4`，parent `0db9b2a`，唯一 commit 只加四個 gate 相關檔。tree=`a7b6a0fc0b25839460eee69271a79198f511a3e9`；image=`thala-ci-test:t0-rehearsal`，ID=`sha256:37fca249d456474bb53139ebb953f02e35e60411b421ab91f113129681c31010`。該分支永不合入。
- 重現 base／建 image：`THALA_T0_BUILD_IMAGE=1 bash docker/tests/m5_t0_rehearsal_base.sh 0db9b2a`。短跑：`python3 docker/tests/m5_t0_workload_acceptance.py --run-id <新 ID> --parallel-window-secs 120 --timeout-secs 420`。在 J20 缺口修正前，預期仍會拒絕。
- 未完成：短窗口整體通過、J20 正式認證；1800 秒驗收依指令未執行。q／t 定稿、J13～J26 全流程與 J25 正向驗收仍由整合包／編排者負責。
- 整合注意：fake JEV transport 增加本 run host root → `/usr/local/bin/curl` 唯讀 bind，Runtime 會逐項 inspect 驗證；F-SEC2 的顯式 mount 映射須帶入它。未修改 Dockerfile。
- 17:15Z closeout：第五場依衝突停線；失敗證據目錄為 `/tmp/thala-m5-t0-t04b-r21-smoke-05/failure-evidence`，host logs、DB／Git／claim／release snapshot 與診斷輸入均保存成功，runtime 與四個 volume 逐一清理成功，沒有 snapshot／cleanup error。前四場也均清理成功。
- `target/m5-t0-04/smoke.json` 保留 `status=failed`、`executed=true`、J20 阻擋及各項已完成的事實；9 個 driver／fixture source SHA-256 與目前候選逐一相符。主分支僅 commit 本包 12 檔；不 push／PR／merge／部署。沒有對正式部署執行任何 Docker 命令。
