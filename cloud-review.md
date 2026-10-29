# WP4 `m5-trial-gate` 對抗審查（增量複審，186d03a）

- 審查 commit：`186d03a69574a72840e04657c345b63bcbaade7e`（`git rev-parse HEAD` 已核對相符）。
- 上一輪：`ee4eb394da59939ec0c593992f6f30a4d5966815`。本輪範圍是 `ee4eb39..186d03a`：WP4 自身 r43～r72 共 30 個 commit，另有 feature/m5-core 併入的 WP5、WP9、WP11、WP12 合併。
- 依據：`docs/m5-spec.md` §1.7、§9.6、§9.8、§13.2 WP4 列、§13.4、§13.5、§12 的 WP4 fixture，以及任務書「編排者裁決」。被裁決為延後、追認或屬他包的項目不列為 finding。
- 環境：測試以非 root 使用者 `builder` 執行，`CARGO_HOME=/tmp/builder-cargo`。已安裝 `gcc-mingw-w64-x86-64`。

## 已實跑

| 指令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `cargo check -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-daemon --features test-support --test m5_trial_gate` | 104 項通過 |
| `cargo test -p thala-daemon --features test-support --test m5_thala_ctl_scripts` | 15 項通過 |
| `cargo test -p thala-daemon --features test-support --test m5_ops_hook_scripts` | 23 項通過 |
| `cargo test -p thala-daemon --features test-support --lib cli_m5` | 29 項通過 |
| `cargo test -p thala-store --test m5_store_api` | 42 項通過 |
| `cargo test -p thala-domain -p thala-store --no-fail-fast` | 1291 項通過，0 失敗 |
| `cargo test -p thala-daemon --features test-support --no-fail-fast` | 1853 項通過，15 項失敗，55 項 ignored；15 項皆屬環境造成，見下 |

**15 項失敗全部屬環境造成，不列為產品缺陷：**

- **非 root 跑不了：** `layout::tests::*` 8 項，錯誤為「owner … expected 0:0／cannot set owner 0:0」，需 root。
- **缺 rsync：** `skills::periodic_scan_tests::s9_6_*`。
- **node 不在 `/usr/bin`：** `m5_pi_vertex` 3 項。測試以 `PATH=/usr/bin:/bin` 找 node，本機 node 在 `/opt/node22/bin`。
- **repo 目錄對非 root 不可寫：** `worktree::s17f_worktree_intent_with_relative_root_*`。
- **在上一輪 ee4eb39 也失敗：** `skills::linux_s9_4_*` 1/1 失敗；`crash::s11_7_crash_after_spawn_adopts_running_wrapper` 在 ee4eb39 失敗 6/6，在 HEAD 失敗 4/5、通過 1/5。兩者都不是本輪引入。

非 root 的 `cargo test --workspace`（不帶 test-support）因雲端磁碟配額不足未完成，未計入。

**探針（只在 repo 副本加測試，repo 本身未改）：**

- **A：** 寫入一筆對照組回報後，`thala_store::facts::load_envelope_observations` 回 `Err(Json("unknown variant control_group"))`。
- **B：** 在 NoCopilot 凍結（含 copilot 列）下，以 stdin 送一筆 copilot `DirectSubagent` 樣本（5,000,000 token、1,000 requests）。結果退出碼 0，回報寫成 `bp=0`、`within`，intake 未關閉。
- **C：** 沒有回報時跑 `envelope status`，閘門關閉且不開 span。之後送新鮮回報，閘門仍然關閉，`spans=[]`。
- **D：** 先開 `start_suspension_if_none(Manual)`，再以 `start_suspension(ProviderThrottle)` 模擬 `harvest/throttle.rs:349` 的呼叫。結果有 2 筆未結束 span，`resume_suspension` 回 `REFUSED：必須恰好有一筆未結束的暫停`。
- **flaky：** 在 PATH 放一個假 `docker`，讓它回出 WP-F 合併主旨，再跑 `thala_ctl_m5_check_flaky`。結果回 `true`，假 docker 也確實被呼叫到：`exec --user thala-core thala-runtime …`。

## A. 上一輪 finding 逐項核對

| 上輪 # | 原嚴重度 | 狀態 | 依據 |
|---|---|---|---|
| 1 | high | 已修 | NoCopilot 的 copilot 列在 `calculate_rows`（`trial_envelope.rs:611`）與 store resume 覆核（`write/m5.rs` resume 的 `applicable`）中略過；install 與 preflight 對該列豁免上限 0（`trial_preflight.rs` `route_envelope_violation`）。Full 路由的上限 0 仍會關閘。`m5_env_no_copilot_zero_copilot_limit_keeps_gates_open_end_to_end` 端到端涵蓋 tick、status、suspend→resume。 |
| 2 | medium | 已修 | 草稿改由 `HostFacts.freeze_draft` 傳入，容器不再讀檔。無 active 凍結時，第 4、5、6、13、15、16 項以草稿判定（`planned`），第 18 項也改讀草稿。有正反例測試：`m5_pre7_freeze_draft_alone_passes_route_checks_without_active_freeze`、`m5_pre7_route_checks_fail_without_active_freeze_or_valid_draft`。 |
| 3 | medium | 已修（claude 部分） | claude 失敗標記只採最近一次 quota 快照之後終止的 job（`trial_envelope.rs:140`～`:157`），恢復後 resume 成功（`m5_env3_*`、`m5_env6_*`）。原情境（claude 與 Vertex 同時耗盡，下週 claude 快照恢復）已可解除。pi／copilot 的殘留另列新 #6。 |
| 4 | medium | 部分已修 | WP4 自己的呼叫端（`suspend`、`observe_frozen`）已改用 `start_suspension_if_none`，並有雙連線測試 `m5_sus3_*`。但 WP9 併入的 `harvest/throttle.rs:349` 仍用不檢查 open span 的 `start_suspension`，不符裁決「呼叫端改用之」。殘留以原嚴重度列為新 #1。 |
| 5 | medium | 已修（依裁決） | (a) 路由鍵已改為 `JudgmentPoint` 序列化名（`m5.sh`）。(c)(d) 第 17 項的 DB 部分改由 daemon 以 store facts 判定（`trial_preflight.rs:364` `judgment_readiness`），不再採用 host bool。(b) 依裁決屬 WP14：HostFacts 已加 5 個原始事實欄位，缺值即 Fail。殘留見新 #7。 |
| 6 | medium | 已修 | 執行期遇無歸屬用量即 REFUSED 並關閘（`usage_records_for`，`trial_envelope.rs:935`）。install 與 preflight 要求凍結 roster 唯一歸屬（`route_envelope_violation`）。依 r54 裁決，NoCopilot 下的 copilot job 用量 REFUSED（`:598`）。對照臂殘留見新 #4。 |
| 7 | medium | 已修（依裁決） | 依 10-27 第五次 #7 與 r57、r58 裁決：daemon tick 不計對照臂；host watch 每輪經 `--control-group-stdin` 回報；resume 必須同次提供 stdin；回報逾 1200 秒即關閘。保留列 `control_group`、`latest_control_group_report_unix`、`record_control_group_report` 均已實作並有測試。讀取端殘留見新 #3。 |
| 8 | medium | 已修 | `route_envelope_violation` 拒絕 `max_consecutive_429=0`、`suspend=0`、`warn≥suspend`、`cooldown=0` 與上限 0。install 與 preflight 共用此檢查，各有逐項反例測試。 |
| 9 | low | 已修 | 改讀 `org.opencontainers.image.revision` 並推 build_id。`m5_preflight_uses_oci_revision_and_derives_build_id` 以 `BuildId::of_integration_tree` 對照。 |
| 10 | low | 已修 | repo、trial 與 inject 分支名改從凍結草稿讀取（`thala_ctl_m5_collect`）。 |
| 11 | low | 已修 | copilot `Requests` 改以凍結後 job 數計算，含未收取的 job（`frozen_job_requests`）。 |
| 12 | low | 已修 | 改用 `rfind`。另外 `load_runtime_agent_observations` 本來就只回每個 harness 的最新一筆。 |
| 13 | low | 已修 | help 不再出現「尚未實作」，tautology 測試已移除，模組級 `dead_code` 允許已刪。 |
| 14 | low | 已修 | watch 預設 600 秒，有測試涵蓋。 |
| 15 | low | 已修 | 改為要求主旨同時含 `m5-flaky-carryover` 與 `WP-F`。新測試的隔離問題見新 #2，掃描窗口問題見新 #8。 |

## B. 本輪 finding 表

| # | 嚴重度 | 檔案:行 | 問題（附具體失敗情境） | 修法 |
|---|---|---|---|---|
| 1 | medium | `crates/thala-daemon/src/harvest/throttle.rs:293`～`:299`、`:349`；`crates/thala-daemon/src/cli_m5/trial_envelope.rs:365`；`crates/thala-store/src/write/m5.rs:538` | **上輪 #4 殘留：單一未結束 span 的契約被 WP9 路徑打破。** WP4 的 `resume`（CLI 與 store）要求恰好一筆未結束 span。但 WP9 的 `suspend_after_throttle` 只檢查有沒有未結束的 `ProviderThrottle` span，然後以非原子的 `start_suspension` 再開一筆。WP9 自己的測試 `m5_thr4_cooldown_accumulation_triggers_suspend`（`throttle.rs:1857`，`:1863` 註解）也把「其他 cause 已開時仍要開 provider_throttle」寫成預期。**情境：** claude 與 Vertex 耗盡，WP4 開了 `external_exhaustion`（或 owner 手動暫停）；還在跑的 pi job 收到 Vertex 429，冷卻累計達門檻，WP9 再開 `provider_throttle`。此後 `thala trial envelope resume` 永遠回 `REFUSED：必須恰好有一筆未結束的暫停`，沒有任何 CLI 能結束單筆 span，唯一出路是作廢凍結。探針 D 已重現。 | 這是跨包契約衝突，需編排者裁決採哪種不變式。(a) 單一 span：WP9 改用 `start_suspension_if_none`，「已有未結束」視為已暫停；或讓 store 的 `start_suspension` 本身拒絕第二筆。(b) 多 cause 並存：WP4 `resume` 與 store 在同一交易內結束全部（或依 cause 結束）open span。無論採哪種，都要補「先開 external／manual，再觸發 throttle，然後 resume」的端到端測試。 |
| 2 | medium | `crates/thala-daemon/tests/m5_thala_ctl_scripts.rs:484`～`:540`（`:523`） | **新測試 `m5_pre_collector_rejects_random_wp_f_mentions`（r72）沒有隔離環境。** 它以 `Command::new("bash")` 直接繼承呼叫者的 PATH、HOME 與 `THALA_CONTAINER`，沒有 `env_clear`，也沒有用 docker／gh stub（同檔其他測試都有）。腳本在暫存 repo 找不到相符主旨時，會走 `docker exec --user thala-core thala-runtime sh -c "git -C /git log …"`。**情境：** owner 主機上跑著真的 `thala-runtime`，受管 repo 就是本 repo，已含 `merge: wt/m5-core/m5-flaky-carryover（WP-F …）`。此時函式回 `true`，測試失敗，而且過程中 exec 進了真實容器、讀取真實狀態。這違反 CLAUDE.md「測試不得讀寫使用者真實設定或 `$HOME` 下的真實狀態」。另外三個 `git` 前置命令只 `unwrap` 了 `output()`，沒檢查退出碼；commit 失敗時測試仍會綠。已用假 docker 重現回 `true`。 | 比照 `run_m5`：`env_clear`，PATH 指向測試 bin 目錄並放 docker stub（回空輸出），`HOME` 設為暫存目錄。git 前置命令要檢查 `status.success()`。 |
| 3 | low | `crates/thala-store/src/facts/m5.rs:1181`～`:1210` | 依 r57 裁決，`envelope_observations` 新增保留列 `harness='control_group'`，且要求「依 harness 彙總的讀取端排除 control_group」。但公開 API `load_envelope_observations` 仍讀全表，再以 `untag!` 還原成 `HarnessKind`。只要有一筆對照組回報（watch 每 600 秒寫一筆），整個函式就回 `Err(unknown variant control_group)`（探針 A）。目前只有測試呼叫它；WP6 報表若沿用，會在試跑期間全面讀取失敗。 | SQL 加 `WHERE harness <> 'control_group'`（或另提供回報專用讀取），並補「有回報列時仍可載入」的測試。 |
| 4 | low | `crates/thala-daemon/src/cli_m5/trial_envelope.rs:612`～`:616`、`:784`～`:811` | r54 裁決要求 NoCopilot 下的 copilot 用量改為 REFUSED 並關閘，但只修了 `job_usage`。對照臂的 copilot `DirectSubagent` 樣本在 `validate_control_samples` 仍對到 copilot 列（恰 1 列，通過），隨後在 `calculate_rows` 因 NoCopilot 略過該列而被丟棄。**情境：** 對照臂誤用 copilot，送入 5,000,000 token、1,000 requests，回報結果卻是 `bp=0 within`，intake 未關（探針 B）。 | NoCopilot 時，`validate_control_samples` 對 copilot 對照樣本回 REFUSED（與 `:598` 對 job 用量的處理一致），並補測試。 |
| 5 | low | `crates/thala-daemon/src/cli_m5/trial_envelope.rs:203`～`:214`、`:293`～`:298`、`:545`～`:551` | 回報缺漏或逾 1200 秒時，fail-closed 只關閘、不開 span。之後 watch 送來新鮮回報，`observe_frozen` 既不會重開閘門，`resume` 也因「沒有恰好一筆 span」被拒（探針 C）。**情境：** 剛 `freeze install`、watch 還沒第一次回報時，有人跑了 `thala trial envelope status`（或 WP8 接線後的第一個 daemon tick），試跑就一直關閘。唯一的恢復方式是先 `suspend` 再 `resume --control-group-stdin`（`m5_env2_control_group_stdin_required_and_resume_reopens_gates` 用的就是這條路），runbook 和錯誤訊息都沒有提示。 | 二選一：成功回報且沒有 open span 時，解除 `origin=trial_envelope` 的 fail-closed 閘門；或在錯誤訊息與 J14／J16 runbook 寫明這條恢復路徑。補對應測試。 |
| 6 | low | `crates/thala-daemon/src/cli_m5/trial_envelope.rs:163`～`:197`；`crates/thala-daemon/tests/m5_trial_gate.rs:4475`～`:4524` | 上輪 #3 只修了 claude。pi（Vertex）與 copilot 的 `weekly_quota_exhausted` 仍取「最後一筆 job 結果」，沒有時效窗。暫停期間不會派新 job，所以 Vertex 恢復觀測不到。**情境：** NoCopilot 下 claude 仍耗盡、Vertex 已恢復，resume 仍判全部 builder 耗盡，續開 `external_exhaustion`，直到 claude 恢復才解除，偏離 m5-owner-39（還有可用 builder 就不該全域停）。`m5_env3_resume_with_one_builder_still_available_reopens_intake` 是在 drain 期間直接插一筆成功的 pi job 結果來模擬恢復，實際上到不了這個狀態，所以這條路徑等於沒被測到。 | 對 pi／copilot 標記加時效窗，或以 per-profile API budget 與 discovery 等恢復訊號覆蓋舊標記。測試改用實際可達的恢復訊號。 |
| 7 | low | `crates/thala-daemon/src/cli_m5/trial_preflight.rs:364`～`:435`、`:878`～`:880`；`scripts/container/thala-ctl.d/m5.sh`（`thala_ctl_m5_check_judgment`） | §1.7 第 17 項要求的 `judgment_providers` 恰一列 `jev`、`monthly_cost_cap_micros>0`、四個 shadow 路由、金鑰物化，在本輪移出第 17 項後只剩 host 的 `judgment` bool 把關，而這個 bool 現在只用在第 3 項。host 腳本也仍以 python sqlite 直接讀 `/state/state.db`。**情境：** shadow 路由少一個點時，第 17 項 Pass，第 3 項卻報 `FAIL creds jev（缺少 JEV 金鑰）`，引導操作者去重做 `sync-creds`。整體仍是 fail-closed，但診斷錯置。 | daemon 端以自身 `DaemonConfig`（providers、cap、shadow_routes）在第 17 項判定。第 3 項只看金鑰形狀，host 不再直接讀 DB。 |
| 8 | low | `scripts/container/thala-ctl.d/m5.sh:365`、`:369` | `check_flaky` 只掃 `git log -n 500`。本分支上 WP-F 合併 `fe59703` 之後已有 285 個 commit。WP5～WP19 陸續合併後，到 J13 時它很可能落在 500 筆之外，第 9 項就會恆判 Fail（fail-closed 的假紅）。 | 改用 `git merge-base --is-ancestor <WP-F 合併 commit> HEAD`，或檢查 WP-F 交付的測試／檔案是否存在，不依賴固定窗口。 |

**對裁決的異議：** 無。

**另外（不計入結論）：** `core_loop.rs:940 m5_trial_sampler_tick()` 仍是空函式。依裁決由 WP8 接線，接線後新 #5 的情境會在每次安裝凍結後自動發生。

結論：需修正
