# 雲端對抗審查：m5-trial-gate（WP4）增量複審 @ 3a56cc6

- 審查對象：`3a56cc63b3d3d348b4f23c7b8f8c9bfef8ea0ec5`（`git rev-parse HEAD` 已核對相符）
- 上一輪：`9dd2f9f0ab0c5d23095e80c8bc555179f88bde65`
- 範圍：`git log --no-merges 9dd2f9f..HEAD` 共 5 筆，其中 `f0dab7f`（m5-spec-writeback r6）是經 `6abf088` 合併進來的 feature 內容、不屬本包；本包本輪修正為 `6abf088..HEAD` 的 4 筆（r76 `8587f3c`、r77 `3711208`、r78 `07a09c5`、r80 `3a56cc6`），16 檔 +1230／−339。
- 依據：`docs/m5-spec.md` §13.2 WP4 列、§13.4、§13.5、WP4 列引用章節與 §12 歸屬 WP4 的 F-*；任務書「編排者裁決」段優先（特別是 10-30 02:30、05:50、07:00 三則）。
- 方式：唯讀；未修改任何既有檔，只新增本檔。

## 1. 驗證執行紀錄

| 項目 | 結果 |
|---|---|
| `cargo fmt --all --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu`、`cargo check -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu`（先裝 `gcc-mingw-w64-x86-64`） | 皆通過 |
| `cargo test -p thala-domain` | 全部通過 |
| test-support 整合測試（`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=line-tables-only`，以非 root 使用者 `rev` 執行） | `m5_trial_gate` 116／116、`m5_thala_ctl_scripts` 17／17、`m5_ops_hook_scripts` 24／24、`m5_interventions_audit` 70／70 |
| 既有行為回歸子集（非 root） | `cli` 37、`monitor` 28（4 ignored）、`regression` 11、`core_loop` 42、`harvest` 38、`envelope` 29、`m5_concurrency_queue` 9、`m5_tier_selection` 18、`m5_copilot` 20、`m5_pi_vertex_wiring` 4、`wp7_r9_rulings` 9、`wp7_r14_rulings` 5，全部通過 |
| daemon lib 單元測試（非 root） | 574 過、9 敗：`layout::tests` 8 項（斷言擁有者 0:0，改以 root 重跑 14／14 通過）、`skills::…s9_6_sync_skills_…`（容器缺 `rsync`）＝**皆環境造成**，所在檔案本包未修改；`trial_*`／`ops::`／`throttle`／`cli::` 相關 49 項全過 |

註：非 root 跑測試需讓 `rev` 能走到 `/root/.rustup`（暫時 `chmod o+x /root`，審查後已還原）。

## 2. 上一輪 finding 核對

| # | 原嚴重度 | 判定 | 說明 |
|---|---|---|---|
| 1 | medium | 已修 | `HostFacts.vertex_key_shape_ok: Option<bool>`（`trial_preflight.rs:77`～`:79`），HostFacts `deny_unknown_fields`，帶 `vertex_api_key` 整份拒收（退出 2）；host `thala_ctl_m5_check_vertex` 在子殼呼叫 `thala_ctl_cred_shape_check pi-vertex` 只印 true／false，移除 `GOOGLE_CLOUD_API_KEY` 退路與 `docker exec` 讀容器內憑證；`tainted()`／redact 加 `AIza` 與兩個 env 名。`m5_pre4_vertex_key_raw_value_stays_in_host_shape_check` 掃 host 暫存目錄快照、stdin、argv、證據檔皆無原值；`m5_pre4_host_facts_refuses_raw_vertex_key` 驗拒收。殘留見本輪 #2。 |
| 2 | medium | 已修 | `throttle_status` 改用 WP9 `derive_throttle_state`、`provider_successes`（改 `pub(crate)`），事件同樣限 `installed_unix` 之後，`now < cooling_until` 才非 open；自寫重播、forge 成功、harness 字串推 provider 皆移除。上一輪情境（6 次＋t=400 一次、now=401）現印 `condition=cooling consecutive_429=7 cooling_until_unix=700`，由 `m5_wp4_throttle_status_matches_core_derivation_after_expired_cooling` 鎖定。殘留見本輪 #1。 |
| 3 | medium | 已修 | 依 10-30 02:30 裁決 #3：(e) 下限改 `issue_registry_minimum`＝`min_cohort_items`＋`skip_cap`（`trial_freeze.rs:272`）；第 10 項 `issue_supply_readiness` 核 open m5-cohort 集合＝登記集合、數量 ≥ 下限、登記與 `control_issues` 無交集，缺清單或無凍結／草稿 fail-closed；host 加 `gh issue list --label m5-control --state all`。6 筆登記（5＋1）可安裝、5 筆 REFUSED、依序提交 #7…#18 無需 skip、對照臂 6 個 cohort 提交 REFUSED、第 10 項正反例 6 種皆有測試，拿掉任一條件會紅。 |
| 4 | medium | 已修 | 依 10-30 05:50／07:00 裁決：`check_preflight`（`trial_freeze.rs:186`）取同目錄檔名字典序最大的 `preflight-YYYYMMDDTHHMMSSZ.json`，要求 `ready` 且與 `evaluate_readiness(checks)` 一致、`build_id == rc_build_id`，否則 REFUSED 並指向 J13；`ReadinessView.build_id` 由 HostFacts 填入；m5.sh 把證據另寫進 `$THALA_HOST_ROOT/config/m5-exit/`（FAIL 也寫）；ops hook 對 `exec trial freeze install --file /etc/thala/…` 那一列寫 `preflight_digest`，Rust `ops_action_hash` 只在 Some 時入 payload，舊鏈不變。`m5_frz_install_requires_ready_preflight_matching_build`（無證據、檔名不合、build 不符／缺、ready 與 checks 不一致、真 J13 FAIL、新 FAIL 蓋舊 ready、真 J13 PASS 可裝）與 `m5_ops_hook_freeze_install_records_preflight_digest`（含鏈驗證）覆蓋。submit 登記清單改讀同一載體 `/etc/thala/m5-exit/issues.json`，evidence 分支上的相符清單已不被採用（有反例）。 |
| 5～14 | low | 依裁決不處理 | 10-30 02:30 裁決「low 10（入 low-backlog）」；本輪對應程式（store `load_envelope_observations`、`trial_envelope.rs`、`trial_sampler.rs`、(j)/(k) 清單、`per_claim_job_max`、parallel-window 輸出、第 10 項寫死 repo）皆未改，維持 backlog。 |

## 3. 本輪修正的檢查面

- **交付物／fixture**：本輪只動 preflight 第 10、16 項、freeze install (e) 與證據綁定、throttle status、WP4-L1 登記清單來源；對應測試均為「其餘合法、只壞一處」的反例＋正例，非 tautology。§12 新 fixture 名稱、`docs/m5-measurement-freeze.md`、J14 runbook 依 10-30 07:00 裁決 6) 於合併回寫處理，不列。
- **fail-closed**：證據目錄讀不到、無合格檔名、JSON 壞、ready 不一致、build-id 缺或不符 → REFUSED 且不寫列；`control_issues` 缺、無凍結／草稿 → 第 10 項 Fail；Vertex 憑證檔缺 → `None` → credential_scope Fail；登記清單讀不到或 digest 不符 → 空清單（只收 RC 缺陷 issue）；ops hook 缺 `THALA_HOST_ROOT` 先 `exit 4`，`freeze_preflight_digest` 的 `os.environ[...]` 不會 KeyError。未見放寬或靜默吞錯。
- **M1～M4**：無凍結時 submit 路徑不變；`ReadinessView.build_id`、`OperatorActionRecord.preflight_digest` 皆 `skip_serializing_if = None`，既有輸出與 hash 鏈不變；其他測試檔只機械補 `preflight_digest: None`；`throttle.rs`／`harvest.rs` 只把兩個函式改 `pub(crate)`（10-30 02:30 裁決 #2「共用 WP9 推導」）。回歸子集全綠。
- **名詞政策與 $HOME**：diff 無 WorkSpec／PolicyGrant／ArtifactRevision 等禁用名、無個人絕對路徑；script 測試 `env_clear` 並以 tempdir 當 `HOME`／`THALA_HOST_ROOT`；`THALA_TEST_M5_EXIT_DIR` 只在 test-support（裁決 1) 追認）。例外見 #2。

## 4. Findings

| # | 嚴重度 | 檔案:行 | 問題（附具體失敗情境） | 修法 |
|---|---|---|---|---|
| 1 | low | `crates/thala-daemon/src/cli_m5/trial_report_views.rs:81`～`:104`、`:109`～`:126`（對照 `crates/thala-daemon/src/harvest/throttle.rs:89`～`:109`） | 上一輪 #2 的修正把 status 的冷卻窗改成只取 `derive_throttle_state` 的 `cooling_until`，並在文件註明「派工過濾在 `now < cooling_until` 時排除」；但 Core 的派工過濾與 launch 複核（`core_loop.rs:994`、`launch.rs:679`／`:695`）用的是 `provider_throttle_deadlines`，它另把每筆 429 的 `retry_after_secs`（夾 24 小時）算進 deadline，status 完全不讀 retry-after。情境 A：anthropic 一次 429 帶 retry-after 3600 → Core 一小時內不派 anthropic，status 印 `condition=open … cooling_until_unix=0`。情境 B：t=0～5 六次 429、第 6 次帶 retry-after 900 → Core 過濾到 t=905，status 在 t=305 後就印 `open`（舊版取 `max(cooldown, retry_after)` 反而對得上）。J19 操作者看到的「冷卻窗」比實際派工排除短；不影響閘門。 | status 以 `provider_throttle_deadlines`（同一讀取快照）取各 provider 的實際 deadline，印 `max(derive 的 cooling_until, deadline)`，`now <` 該值即非 open；補 retry-after 正反例，斷言與 Core deadline 相同。 |
| 2 | low | `scripts/container/thala-ctl.d/m5.sh:520`；`crates/thala-daemon/tests/m5_thala_ctl_scripts.rs:524` | 改寫後的 `thala_ctl_m5_check_vertex` 註明「只判定 sync-creds 交付的 Vertex 憑證檔」，但仍保留 host 的固定路徑 `/etc/thala/creds/pi/vertex-key` 當退路；sync-creds 只交付到 `$THALA_HOST_ROOT/creds/pi/vertex-key`，容器拿不到 host `/etc/thala/creds`。情境：host 上 `$THALA_HOST_ROOT/creds/pi/vertex-key` 不存在、但 `/etc/thala/creds/pi/vertex-key` 有一份合格檔 → 第 16 項判 PASS，Core 實際沒有憑證。另外新測試 `m5_pre4_vertex_key_shape_check_reports_bool_only` 跑真函式，「缺憑證檔」一例依賴測試主機不存在該系統路徑（測試讀到 tempdir 外的真實設定），主機若有該檔就會讀到真憑證並翻紅。 | 刪除 `/etc/thala/creds/pi/vertex-key` 退路，只看 `$THALA_HOST_ROOT/creds/pi/vertex-key`（未設 `THALA_HOST_ROOT` 即不送欄位、fail-closed）；測試因此不再碰 tempdir 外路徑。 |

## 5. 範圍外觀察（不計入結論）

- 安裝時的 `check_preflight` 與 ops hook 的 `preflight_digest` 各自在不同時點挑「最新證據」；兩者之間若剛好有新的 preflight 寫入，ops 列的 digest 會與 install 實際驗的檔不同。報表本來就不驗此 digest（10-30 07:00 裁決 3) 已記 low-backlog），僅供 backlog 參考。

## 6. 對裁決的異議

無。

結論：可合併
