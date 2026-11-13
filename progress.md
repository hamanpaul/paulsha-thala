# T0-04b 第五輪進度

狀態：停線待編排者裁決；尚未實作修正、未執行短窗口 smoke 或 1800 秒正式驗收。
本輪只讀取指定失敗現場與本 worktree 原始碼，沒有建立或操作 Docker 資源。

## coverage reviewer 卡住的診斷

- 指定失敗 DB 以 SQLite `mode=ro` 開啟。job `j-89666ff77130155c@1` 為 `ready`，選定 `claude:claude-sonnet-5-5`；selection trace 的 `entered_api=false`。
- 失敗現場 `state.tar` 的 `daemon-doctor.json` 對該 job 記錄 `worktree_add_failed`：「連續三次 worktree 準備失敗（含 candidate ref 無法解析），停止解析與準備」。
- reviewer 的 candidate `d5a41cfda28e33bf2b9b77b23d595cbf263a28d02041ed3aeb6e0d04488ad1aa` 已接受，卻沒有任何 live `candidate_refs`；coverage 亦沒有 git operation。
- coverage fixture 的 `authorization.allowed_git_operations=[]`，adapter 產生的 coverage plan 亦為 `required_closing_operations=[]`。`candidate_ref_producers` 要求這兩處都有 `create_candidate_ref` 才會建立 ref（`crates/thala-domain/src/next_step.rs:5854`）；reviewer 的 `checkout_for_job` 必須解析 live candidate ref（`crates/thala-daemon/src/launch.rs:2032`）。這是目前可追溯的直接阻擋鏈，應同時補齊授權與 plan，並補真 CLI 回歸。
- `api_budget_remaining=0` 另有原因：pi discovery 為 `logged_out`、兩個 profile key 均不存在，google-vertex budget 為 0；`apply_api_budget_config` 在 pi 不可用時回報 0（`crates/thala-daemon/src/core_loop.rs:9844`）。它不能解釋本次走 Claude 訂閱的 reviewer 卡住，仍須依 R20 補 fake pi、API budget 與 discovery。
- coverage 使用 `cross_validation`，產品 workflow 要求兩份獨立 review。既有完成 oracle 只要求一份 accepted pass，沒有檢查 closure；修正時必須一併保留 closure 的正式驗收，不能僅讓第一個 reviewer terminal 即宣告成功。

## R20(m) 與指定 image 的衝突

指定失敗 runtime inspect 的 image source tree 為 `24e1e6aca2f694d8cb9da66561651be960faac75`（406c6ad）。以 `git cat-file -e <tree>:<path>` 核對，以下四檔全部不存在：

- `.thala/gates/unit.json`
- `.thala/gates/integration.json`
- `gate.py`
- `m5_t0_candidate.py`

R20(m) 要求這些 gate fixtures 在 seed 的 base commit 內，且 J14 後不得再直接 commit。可是 fake-freeze generator 的 `managed_repo_base` 強制 base tree 等於 image source tree（`crates/thala-testkit/src/m5_fake_freeze.rs:160`），正式 J14 的 `check_target_branches` 也強制同一條件（`crates/thala-daemon/src/cli_m5/trial_freeze.rs:415`，F-FRZ7）。因此單純把 `_install_fixture_gates` 移到 seed 前，會在 generator／正式 J14 被拒絕。改 generator 一處亦不足以解決，不能覆寫 build/source identity 或安裝後改 freeze 繞過。

依本輪指令「規格不明或與計畫衝突時，照裁決處理；裁決沒涵蓋的，停下來」，在修改實作前停線；尚未修改任何 Rust、runtime、adapter、harness、claim fixture 或 Dockerfile。

編排者選項：

1. 建議提供新的、source tree 已含上述 gate fixtures 的匹配 ci-test image，並允許本包用該 image 取代固定 406c6ad；保留正式 J14 的 base-tree 契約。
2. 若必須固定 406c6ad，需另行明確裁決 T0 fixture base 與 image source tree 的關係，並授權必要的 generator／正式 J14／規格與回歸變更；這會擴大本包範圍，不自行採用。

## 其餘 R20 盤點與交付

- q：現有 claim 授權沒有 pi argon，harness helper 只支援 Claude／Codex；尚未修正共同視窗與 UID 驗收。
- t：失敗 daemon config 沒有 `egress_allowlist`；尚未修正。
- shadow：失敗設定已是 `shadow_recording=true`，但 JEV `monthly_cost_cap_micros=0`，doctor 明確記為未註冊；須補合法 provider cap、fake credential 與經正式 transport／worker 的離線 fake 接線，尚未實作。
- 診斷斷言通過：ready job、accepted candidate、缺 live ref、缺 coverage git operation、空授權、doctor、非 API selection、四個 gate 路徑缺失均核對一致。
- `target/m5-t0-04/smoke.json` 明確記錄 `status=blocked`、`executed=false` 與上述診斷證據；它不是通過的煙霧測試。
- Python／Rust 沒有變更，因此未執行 py_compile、regressions 或 Cargo。runtime 未修改，其 20 項 regression 未重跑。
- 未完成：coverage 修正與 closure、q／m／t／shadow 接線、短窗口完整通關。沒有 push／PR／merge／部署。
