# 雲端對抗審查：m5-trial-gate（WP4）整包審查 @ 9dd2f9f

- 審查對象：`9dd2f9f0ab0c5d23095e80c8bc555179f88bde65`（`git rev-parse HEAD` 已核對相符）
- 範圍：`git log --no-merges 0698ef46f7d8..HEAD`（44 筆；淺 clone 下 `fb632bd` 無父節點故一併列出）與 `git diff 0698ef46f7d8..HEAD`（28 檔，+14998／−105）
- 依據：`docs/m5-spec.md` §13.2 WP4 列、§13.4、§13.5、WP4 列引用章節（§1.7、§5.1～§5.10、§9.6～§9.8、§4.14）、§12 歸屬 WP4 的 F-*；任務書「編排者裁決」段優先於規格原文。
- 審查方式：唯讀；未修改任何既有檔，只新增本檔。

## 1. 驗證執行紀錄

| 項目 | 結果 |
|---|---|
| `cargo fmt --all --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu`、`cargo check -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu`（先 `apt-get install gcc-mingw-w64-x86-64`） | 皆通過 |
| `cargo test --workspace --no-fail-fast`（root） | 失敗集中在 store 維護鎖拒絕 root 的測試＝**環境造成**；失敗的 13 個測試執行檔改以非 root 使用者（`useradd rev`）重跑：thala-store 全部通過；thala-daemon 只剩 `layout::tests` 8 項（斷言擁有者須為 0:0，root 下通過）、`s9_6_sync_skills_…`（容器缺 `rsync`）、`m5_pi_vertex` 3 項（測試把 PATH 限為 `/usr/bin:/bin`，本機 node 在 `/opt/node22`）＝**皆環境造成**，與本包無關 |
| `cargo test -p thala-daemon --features test-support`（CI 設定 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=line-tables-only`，非 root） | `m5_trial_gate` 111／111 通過；`m5_thala_ctl_scripts` 15／15、`m5_ops_hook_scripts` 23／23、`m5_interventions_audit` 70／70 通過；其餘執行檔的失敗皆為環境造成、且所在檔案本包未修改：daemon lib `layout::tests` 8 項與 `s9_6_sync_skills_…`（同上）、`m5_pi_vertex` 3 項（同上）、`skills` 2 項（非 root 不能 chown、沙箱程序回收）、`worktree` 1 項（非 root 不能寫 crate 目錄）、`crash::s11_7_crash_after_spawn_adopts_running_wrapper`（同一測試重跑 2 次 1 過 1 敗，偶發）、`release` lifecycle 在非 root 下停滯被中止 |

註：非 root 跑 test-support 需讓 `rev` 能走到 `/root/.rustup`（`chmod o+x /root`，審查後已還原）；`tests/common` 會檢查 toolchain 可執行檔，屬環境。

## 2. 交付物對照（§13.2 WP4 列）

| 交付物 | 實作 | 測試 | 判定 |
|---|---|---|---|
| preflight 18 項（含 Q-F4 口徑、`issues:read`） | `cli_m5/trial_preflight.rs`、`thala-ctl.d/m5.sh` | F-PRE1～F-PRE7 具名＋多個反例 | 有；第 10 項見 #3；第 3／16 項見 #1；第 17 項見 #12；§5.2 證據連結缺漏見 #4 |
| freeze install（分支／base／tier／映射表／(m)）、status、supersede | `cli_m5/trial_freeze.rs`、`trial_report_views.rs` | F-FRZ1、F-FRZ2、F-FRZ7、F-ISS5、F-PRE7、`m5_wp4_freeze_status_supersede_roundtrip` | 有；(e) 見 #3、(j) 見 #10、(k) 見 #8 |
| lane open（簽註）／close | `cli_m5/trial_lane.rs` | F-LNE4、F-LNE8、`m5_wp4_lane_open_scenario_and_close_rules` | 有 |
| issue skip（三參數）／add-rc-defect | `cli_m5/trial_issue.rs` | F-ISS1、F-ISS2、F-ISS4、F-ISS6 | 有 |
| envelope（試跑自身用量＋帳號訊號、cause）、suspend／resume | `cli_m5/trial_envelope.rs`、store `start_suspension_if_none`／`resume_suspension`／`record_control_group_report`／`latest_control_group_report_unix` | F-ENV2～F-ENV7、F-CLK8（簽註部分）及大量反例 | 有；#5、#6、#7、#9、#11 |
| throttle status | `trial_report_views.rs::throttle_status` | `m5_wp4_throttle_*` | 有；與權威推導分歧見 #2 |
| parallel-window certify、reservation audit | `trial_report_views.rs` | `m5_wp4_readonly_views_do_not_write` | 有；輸出形式見 #14 |
| `thala-ctl.d/m5.sh`（preflight、watch） | 已接 `thala-ctl main()` | `m5_thala_ctl_scripts`、`m5_ops_hook_scripts` | 有 |
| envelope 觀測與暫停（daemon 判定函式） | `trial_envelope::daemon_envelope_tick` | F-ENV5、`m5_env5_sampler_scheduled_observation_and_auto_suspend` | 有（主迴圈接線依裁決屬 WP8）；`trial_sampler.rs` 越界見 #13 |
| WP4-L1：`submit --lane／--spec-input`、登記清單、`ClaimStatusView.lane` | `cli.rs` submit 分派、`monitor/server.rs`、`projection.rs` | `m5_wp4_l1_*` 6 項 | 有，符合 10-30 01:35 裁決 |

## 3. Fixture 對照（歸屬 WP4 者）

| Fixture | 測試 | 退化敏感度 |
|---|---|---|
| F-FRZ1 | `s18_1_freeze_install_checks_digest_taxonomy_price_issues_rc_route` 等 4 項 | 每項檢查各自以「其餘合法、只壞一處」反例＋控制組驗證，拿掉任一檢查即紅 |
| F-FRZ2 | `s18_1_counted_kinds_must_equal_domain_list` | 缺一種與重複一種皆測 |
| F-FRZ7 | `s18_1_freeze_binds_target_repo_branches_and_base_commit` | base tree、缺分支、tip 前進、trial＝inject、inject＝evidence、非 40 hex、tier digest／revision 皆有反例 |
| F-LNE4、F-LNE8 | `m5_lne4_…`、`m5_lne8_…`、`m5_wp4_l1_submit_lane_unknown_closed_or_over_cap_refused` | 有效 |
| F-ISS1／2／4／5／6 | 具名測試＋`m5_wp4_l1_cli_submit_applies_registry_order_under_freeze` | 有效（含 evidence 分支登記清單被改的反例） |
| F-PRE1～F-PRE7 | 具名測試（F-PRE6 規則半邊依 10-28 裁決延至 WP12-11） | 有效；但 F-PRE1 固定以 12 筆 m5-cohort 為合法輸入，見 #3 |
| F-ENV2～F-ENV7 | 具名測試＋resume／並行／崩潰／高水位等反例 | 有效 |
| F-CLK8（簽註部分） | `m5_clk8_…` | 有效（驗 resume 未附簽註存 NULL） |

## 4. Findings

| # | 嚴重度 | 檔案:行 | 問題（附具體失敗情境） | 修法 |
|---|---|---|---|---|
| 1 | medium | `scripts/container/thala-ctl.d/m5.sh:504`、`:643`、`:274`～`:276`；`crates/thala-daemon/src/cli_m5/trial_preflight.rs:75`、`:945` | Vertex API key 原值跨信任邊界交給 Core。`thala_ctl_m5_check_vertex` 讀 `$THALA_HOST_ROOT/creds/pi/vertex-key`（或 `GOOGLE_CLOUD_API_KEY`，或以 `--user thala-core` 讀容器內 cred 路徑）並把原值寫進 host 暫存檔 `$work/in/vertex_api_key`，再放進 HostFacts JSON 的 `vertex_api_key`，經 `docker exec -i --user thala-core … thala trial preflight` 的 stdin 交給 Core UID 程序。§2.2 規定 Core 對「copilot、pi Vertex 憑證檔」為「—」，§1.7 第 3 項「只報存在與否」，§2.4 第 7 點不得外流。情境：owner 跑 `thala-ctl m5 preflight`，Core 程序記憶體與 host 暫存檔都持有 `AIza…` 原值；host 端 `tainted()` 不攔 `AIza` 形狀。 | host 端做離線形狀檢查（沿用 `sync-creds` 的檢查），HostFacts 只送 `vertex_key_shape_ok: bool`；不寫原值暫存檔；容器端不收原值；F-PRE4／credential_scope 測試改用布林。 |
| 2 | medium | `crates/thala-daemon/src/cli_m5/trial_report_views.rs:103`～`:213` | `trial throttle status` 自寫一套限流重播，與 WP9 權威推導 `harvest/throttle.rs::derive_throttle_state`／`provider_successes`（派工過濾 `provider_throttle_deadlines` 與 `suspend_after_throttle` 所用）不同：冷卻到期就把連續數歸零、冷卻窗只開一次且取 `max(cooldown, retry_after)`、provider 以 harness 字串推（不走 `provider_of`）、另把 forge 成功算入。情境：`max_consecutive_429=6`、`cooldown_secs=300`，t＝0～5 共 6 次 429、t＝400 再 1 次、now＝401：status 印 `condition=open consecutive_429=1 cooling_secs_total=300`（本包測試 `m5_wp4_throttle_expired_cooling_resets_streak_and_keeps_total` 即斷言此值）；Core 端得 consecutive＝7、cooling＝301、`cooling_until`＝700，該 provider 被派工過濾到 700，實為 Cooling。違反單一狀態權威，J19 操作者看到錯誤狀態。 | status 直接呼叫 WP9 的同一推導函式（改 `pub(crate)` 共用），刪除自寫版本；測試改為斷言 status 與 Core 推導一致。 |
| 3 | medium | `crates/thala-daemon/src/cli_m5/trial_freeze.rs:40`、`:223`；`crates/thala-daemon/src/cli_m5/trial_preflight.rs:247` | 規格內部衝突（依 CLAUDE.md 回報、不自行裁決）：程式依 §5.1(e)／§1.7 第 10 項寫死「issues ≥12、m5-cohort open issue ≥12」，但 m5-owner-43（10-26，晚於 m5-owner-38）已把 12 個 issue 拆成 cohort 6 個（標籤 m5-cohort：#7、#8、#9、#13、#14、#18）與對照臂 6 個（改標 m5-control）。情境 A：issues.json 只登記 6 筆 → `freeze install` REFUSED「issues 登記少於 12 筆」。情境 B：登記 12 筆 → preflight 第 10 項必 FAIL（m5-cohort 只剩 6 個）；即使略過，提交 #13 時 #10～#12（對照臂、永不以 cohort 提交）未提交也無 skip（三種 skip 理由皆不適用、`skip_cap`＝1）→ REFUSED。T1 無法開始。 | 請編排者裁決登記下限與第 10 項口徑（例如改讀凍結值：登記數 ≥ `min_cohort_items`＋備援、第 10 項核 m5-cohort 與 issues.json 一致），程式改讀凍結欄位而非常數，並補 6 筆登記的正例。 |
| 4 | medium | `scripts/container/thala-ctl.d/m5.sh:646`～`:680`；`crates/thala-daemon/src/cli_m5/trial_freeze.rs:75`～`:123` | 缺漏交付物（§5.2）：「輸出存 `docs/m5-exit/preflight-<ts>.json`，並把其 digest 寫進凍結後第一列 `ops.jsonl`」只做了前半；沒有任何程式把 preflight 證據 digest 綁到凍結（`OperatorActionRecord` 也無承載欄位），`freeze install` 亦不檢查是否存在 ready 的 preflight。情境：T1 直接 `freeze install`（從未跑或跑了 FAIL 的 preflight）完全可行，DB 與 ops 紀錄都無法指出開跑時的就緒證據，報表無從驗 §5.2。無對應測試，任務書裁決也未見延後此項。 | 回報契約缺口並請裁決載體（例如 hook 在 `exec trial freeze install` 那列帶 preflight digest，或 install 讀最新 `preflight-*.json` 驗 `ready=true` 後把 digest 寫入凍結列）；補 fixture。 |
| 5 | low | `crates/thala-store/src/facts/m5.rs:1181`～`:1213` | `load_envelope_observations` 未排除 `harness='control_group'` 保留列（10-28 r57 裁決要求既有讀取端排除）。任何一次 `--control-group-stdin` 回報後，此 pub API 對該列做 `untag!` 會回 serde 錯誤，整個讀取失敗；目前只有測試呼叫，WP6 報表讀包絡觀測時會整體失敗。 | SQL 加 `WHERE harness <> 'control_group'`；補「有對照組列仍可讀」的測試。 |
| 6 | low | `crates/thala-daemon/src/cli_m5/trial_envelope.rs:553`～`:566` | 觀測列只依 300 秒間隔寫入。部署時 daemon tick（依裁決 #7 不帶對照臂）每 300 秒寫一列，watch 經 stdin 算出的「試跑臂＋對照臂」合計幾乎永遠未到期而不落列，高水位因此不含對照臂。情境：試跑臂 50%＋對照臂 40%＝90%：watch 當下回 `warn`，但 DB 只有試跑臂 50% `within` 與 control_group 列 40% `within`，報表的 Warn 標註遺漏。（≥100% 的暫停仍在 watch 當下觸發，不受影響。） | stdin 帶對照臂且合計高於已寫高水位時強制寫列（比照 `resume_suspension` 的 `increased` 分支），並補 daemon＋watch 交錯的測試。 |
| 7 | low | `crates/thala-domain/src/trial.rs:29`；`crates/thala-daemon/src/cli_m5/trial_envelope.rs:573`～`:686` | §9.6 第 2 點包絡表的「每張 claim job 數上限 24」（`per_claim_job_max`）凍結後沒有任何讀取者：install 不驗 >0、envelope 不計、無執行點。規格未定越線行為。 | 請編排者裁決執行點（WP4 envelope 或 WP7 上限）；至少 install 驗 >0。 |
| 8 | low | `crates/thala-daemon/src/cli_m5/trial_freeze.rs:50`～`:72` | (k) 提醒清單與 hook 實際命令名不一致：`exec trial suspend`／`exec trial resume`（hook 與 WP5 範本為 `exec trial envelope suspend／resume`）、`exec intervene`（範本為 `exec intervene record` 等）；且缺本包自己的、被 hook 判為變更型的 `exec trial parallel-window certify`、`exec trial reservation audit`、`exec trial lane close`。情境：以 `docs/m5-measurement-freeze.md` 範本安裝會誤報 3 條、漏報上列命令；漏報者執行期未入 command_map 即預設計入介入。 | 清單改依 hook 的命令命名規則產生（或直接比對範本），補上本包命令。 |
| 9 | low | `crates/thala-daemon/src/cli_m5/trial_envelope.rs:202`～`:212`、`:324`～`:331`、`:341`～`:367` | 關閘但沒有 span 的 fail-closed（對照組回報逾 1200 秒、`suspend` 在關閘後開 span 前中斷、暫停中 supersede）之後，`trial envelope resume` 一律 REFUSED「必須恰好有一筆未結束的暫停」，daemon tick 也不會重開。情境：watch 停 21 分鐘 → daemon 關 intake／Drain；watch 恢復且回報正常後 intake 仍永久關閉，只能用 M4 `intake open`＋`drain --reopen`（不經 resume 的包絡覆核、且在 ops 中預設計入介入）。 | resume 允許「無 open span、但有 origin=trial_envelope 閘門」時走同一覆核後重開；或 fail-closed 時同交易開 span。 |
| 10 | low | `crates/thala-daemon/src/cli_m5/trial_freeze.rs:402`～`:418`；`crates/thala-daemon/src/cli_m5/trial_preflight.rs:630`～`:640` | (j) 以 `loaded.iter().any(...)` 接受任何歷史載入的 tier 表列，不限目前 daemon 使用中的表。情境：先載 R1、後改設定載 R2（Core 選模用 R2），凍結綁 R1 仍可安裝且 preflight 第 15 項以 R1 判 PASS，凍結口徑與實際選模不符且無偵測。 | 只比對最新 `loaded_seq` 列（或 daemon 設定中的表）。 |
| 11 | low | `crates/thala-daemon/src/cli_m5/trial_envelope.rs:127` | `detect_account_exhausted` 對無法解析的 quota 快照 `if let Ok(..)` 靜默略過，改看更舊的快照，與 10-27 裁決 #2「所有用量讀取／驗證失敗一律關閉 intake 與派工閘門」不符。情境：最新 claude 快照損壞（實為耗盡），讀到較舊的未耗盡快照 → 不判耗盡。 | 解析失敗回 `Err`，由 `close_gates_on_error` 關閘。 |
| 12 | low | `crates/thala-daemon/src/cli_m5/trial_preflight.rs:364`～`:433`；`scripts/container/thala-ctl.d/m5.sh:377`～`:502` | §1.7 第 17 項的設定部分（`judgment_providers` 恰一列 jev、`monthly_cost_cap_micros`>0、四個 shadow 點皆有路由）未在第 17 項判定；只在 host `thala_ctl_m5_check_judgment` 折入 `judgment` 布林，而該布林只被第 3 項使用。情境：shadow 路由缺一點 → 報 `FAIL credentials`（誤導補救命令 `sync-creds`），第 17 項仍 PASS。 | 第 17 項直接讀 `DaemonConfig` 檢查這三條（CLI 已持有設定）。 |
| 13 | low | `crates/thala-daemon/src/trial_sampler.rs:1`～`:29` | `trial_sampler.rs` 屬 WP8（§13.4「取樣器」、§13.1 第 3 點）；10-22 裁決 (3) 為「判定函式由 WP4 各自模組提供，WP8 只接線」。本包在 WP8 檔內新增 `observe_envelope_tick`／`tick`，未見授權，WP4×WP8 合併時必衝突。 | 移除；保留 `trial_envelope::daemon_envelope_tick` 供 WP8 接線。 |
| 14 | low | `crates/thala-daemon/src/cli_m5/trial_report_views.rs:216`～`:230`；`crates/thala-daemon/src/cli_m5/trial_preflight.rs:241` | `parallel-window certify` 只印 JSON 清單、恆退出 0，無 J20 的 `PASS windows=<n>`／不足即 `FAIL`（§4.14 表只寫「輸出清單」，屬規格內部差異）；另第 10 項把 repo 寫死為 `hamanpaul/paulsha-thala`，未用凍結 `source_repo`。 | 請裁決 J20 輸出；第 10 項改用凍結（或草稿）`source_repo`。 |

## 5. 其他檢查

- fail-closed：凍結檔讀不到＝用法錯、內容不合＝REFUSED 且不寫列；envelope 的用量讀取、歸屬、對照臂、Claude 換算基準缺漏、NoCopilot 出現 copilot 用量皆關 intake 與 Drain；resume 單一 IMMEDIATE 交易覆核凍結／span／facts 版本，崩潰與並行有測試。除 #9、#11 外未見放寬或靜默吞錯。
- M1～M4 行為：`thala submit` 改走 `submit_claim_m5(…, 預設 placement, 空清單)`，與既有 `submit_claim` 委派等價；`REFUSED`→退出 3 與凍結期 `--smoke` 4→3 依 10-30 裁決 (4)；`ClaimStatusView.lane` 為 None 不序列化；`throttle.rs` 的 `m5_thr4` 期望改寫依 rv6 #1 授權；WP5 的 `m5_aud1` 移出 `m5 watch`（改為有界的新測試，斷言等價）。未見其他既有測試期望被改。
- 名詞政策：diff 未出現 WorkSpec／PolicyGrant／ArtifactRevision 等禁用名；未見個人絕對路徑。
- `$HOME`：測試一律以暫存目錄覆寫 `HOME`；host 腳本讀 `$HOME/prj_pri/thala-model-eval/v1` 屬規格 §9.6 第 3 點的唯讀來源。

## 6. 範圍外觀察（不計入結論）

- WP9 `harvest/throttle.rs::reviewer_only` 在 NoCopilot 路由把 `pi:gemini-4-argon` 視為只審不建，與 m5-owner-63 角色表（§10.2 第 5 點：NoCopilot 的 builder 含 argon）及本包 `route_roster` 不一致；影響 provider 限流「全部 builder 同時冷卻」的判定集合。

## 7. 對裁決的異議

無。

結論：需修正
