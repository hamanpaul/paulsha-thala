# 雲端對抗審查：m5-isolation-egress（WP8）整包 @ 67b616a

- 審查對象：`git log --no-merges d7f25e6c94cb4961ef2b5dbbcd024d4f5241538e..67b616a66b4c4aea85b341f7bbed36d2f0626092`（41 個 commit）與同範圍 `git diff`（65 檔，+23825／−109）。
- `git rev-parse HEAD` = `67b616a66b4c4aea85b341f7bbed36d2f0626092`（相符）。
- 依據：`docs/m5-spec.md` §13.2 WP8 列、§13.4 WP8 掛點、§13.5 授權列、§6.6 第 6 點、§9.1、§9.3、§12.2 歸屬 WP8 的 F-*；任務書「編排者裁決」段優先於規格原文。被裁決為延後／追認／已知限制／WP19 的項目未列為 finding。

## 驗證紀錄

| 項目 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`、test-support 版、Windows clippy（test-support） | 皆通過（自行安裝 `gcc-mingw-w64-x86-64`） |
| `cargo test --workspace`（以非 root 使用者 `rev` 逐執行檔跑） | 見下方「測試結果」 |
| `cargo test -p thala-daemon --features test-support`（非 root） | 見下方「測試結果」 |
| WP8 root 驗收 fixture（root＋`THALA_M5_ROOT_FIXTURES=1`，本機實跑） | 6 支全紅：5 支在建 state DB 時被 store 拒絕（finding #2，非環境因素）；`m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon` 需容器內 `/opt/thala/bin/thala-isolation-probe`（環境）。F-EGR8／F-ISO11／F-EGR10～12 的 root＋Docker 驗收需真 image 與 host 擷取權限，未跑 |
| 測試是否寫入 `$HOME` | 以全新 `HOME=/home/rev` 跑完全部測試後比對目錄清單，無任何新增檔案 |

### 測試結果

- `cargo test --workspace`（非 test-support，176 個測試執行檔）：2356 passed／13 failed／6 ignored。13 個失敗都是環境因素（見文末），沒有任何一個落在本包變更的程式路徑。
- `cargo test -p thala-daemon --features test-support`（100 個測試執行檔）：1854 passed／16 failed。16 個失敗都是環境因素或基準 `d7f25e6` 本來就紅（見文末）；`release` 執行檔超過本機每檔 20 分鐘上限沒跑完（M4 lifecycle 長測試，`release.rs` 不在本包 diff）。
- 本包新增或改動的測試全綠（非 root）：`m5_isolation_egress`（63 passed／9 ignored，含 `m5_iso7_launch`、`m5_iso4_rediscover`、`m5_egress_provider`、`m5_isolation_parallel` 子模組）、`m5_egress_verdict_cli` 13、`m5_egress_verdict_scripts` 2、`m5_exec_root_scripts` 1、`m5_gate_egress_cli` 4、`m5_dockerfile_lint` 4、`m5_egress_capture_scripts` 14（PID 1 會回收殭屍時）、`m5_iso6_isolation_cli` 9、`m5_residue` 11、store 的 `m5_store_api`／`m5_egress_store`／`m5_concurrency_queue`／`immutability`／`migration_m5`、domain 的 `m5_iso5_isolation_incident`，以及 lib 內 `isolation_run`／`uid_lease`／`harvest`／`trial_sampler`／`retention`／`monitor` 的新單元測試。
- 「全綠」不代表 fixture 夠強：#1、#3、#5 都是現有測試沒有覆蓋、退化也不會紅的情境。

## Findings

| # | 嚴重度 | 檔案:行 | 問題（附具體失敗情境） | 修法 |
|---|---|---|---|---|
| 1 | high | `crates/thala-daemon/src/uid_lease.rs:583`（`record_agent_exited_at_tree_exit`）、`crates/thala-daemon/src/harvest.rs:438`～`:452` | **AgentExited 檢查點判出 Leak／Residue／Diverged（或無探針失敗的 Missing）時，不寫任何 `isolation_incidents`。** 事故只在 BeforeAgent／launch_prepare 拒絕點（`launch.rs` `refuse_for_isolation`）與 AgentExited「探針本身失敗」（`probe_error`／`probe_rejected`）時寫入；`record_agent_exited_once` 成功回 `Ok(Some(record))` 後直接 `return Ok(())`，全 repo 沒有任何地方以 `kind='diverged'`（schema CHECK 有此值）或 `phase='agent_exited'`＋leak／residue 寫事故。harvest 端只把結果改成 `Failed(Sandbox)`。具體情境（即 F-ISO10）：容器 job 期間 agent `chmod 0755 $HOME` → AgentExited 探針 `denied` 少 1 → `job_isolation_verdict`＝Diverged → harvest 標 `Failed(Sandbox)`；但 (a) `inspect` 的 `isolation_suspect`（ISO-3 規定由事故歷史推導）＝false；(b) claim 不進 `BlockedReason::IsolationIncident`，只有該 stage 因 `JobRecoveryBlocked(Sandbox)` 被移除 producer，同 claim 的獨立 stage（如 unit-gate）照常派工；(c) ISO-7 全域停派只看未裁決事故 → 其他 claim 繼續 launch；(d) owner 無事故可 `trial isolation resolve`。違反 §9.1 第 6 點（任一 Leak／Residue／Missing／Diverged → suspect、blocked、stop-the-line、T2 暫停等 owner 裁決）、F-ISO5、F-ISO10「job suspect」與 10-29 ISO-1～7 裁決（suspect 由事故推導、全域停派）。現有測試 `m5_iso5_leak_marks_job_suspect_and_claim_blocked` 只斷言 `JobRecoveryBlocked(Sandbox)`，`m5_iso10_*` 只斷言 verdict，皆未驗事故／suspect／停派，所以退化不會紅。 | 在 root daemon 的程序樹結束點（`record_agent_exited_at_tree_exit`，`mark_uid_processes_cleared` 之前、同一 fail-closed 規則：寫失敗不清標記）於探針列寫入後呼叫 `job_isolation_verdict`，非 Clean 即 `record_isolation_incident(phase='agent_exited', kind=leak/residue/diverged/missing)`；補測試：AgentExited Diverged／Leak → 事故存在、`isolation_suspect=true`、claim 整張 `IsolationIncident` 受阻、`launch_ready_jobs` 全域停派。 |
| 2 | medium | `crates/thala-daemon/tests/m5_isolation_parallel/mod.rs:258`；`crates/thala-daemon/tests/common/launch_recovery.rs:725`（經 `m5_isolation_egress.rs:1088`） | **WP8 的容器 root 驗收 fixture 在 root 下必然失敗，從未能跑綠。** `Fixture::new` 以 root 呼叫 `thala_store::connection::open_path` 建立不存在的 state DB，store 依 `connection.rs:607` 規則拒絕（`root 不可在 state database 不存在時建立維護鎖`），而 `require_root()` 又強制必須是 root。本機以 root＋`THALA_M5_ROOT_FIXTURES=1` 實跑：`s12a_three_claims_concurrent_no_crosstalk_fs_probe`（F-PAR2）、`s12a_three_harness_credentials_granted_concurrently`（F-PAR9）、`m5_iso2_four_concurrent_leased_uids_danger_full_access_argv_cannot_read_peers`（F-ISO2）、`m5_iso3_uid_reuse_after_lease_release_no_residue`（F-ISO3）、`m5_iso5_before_agent_leak_never_spawns_wrapper`（F-ISO5 root 版）全部在建 DB 處 panic。這不是環境問題：WP18 的 CI 容器 root 步驟同樣是 root。既有 root 測試（`tests/uid.rs` 的 `quota_collection_as_core`）是以 Core 身分建 DB 才避開。 | root fixture 改以非 root 身分（`TEST_CORE_UID` 子程序或先由非 root 建好 DB 檔）初始化 store，再以 root 做 setuid／chown；本包內至少以 root 實跑一次上列 5 支並附輸出。 |
| 3 | medium | `scripts/container/thala-ctl.d/egress-capture.sh:203`～`:233`（live decoder）；`crates/thala-daemon/src/trial_sampler.rs:396`（`container_egress_verdict` 包裝）、`crates/thala-daemon/src/cli_m5/egress.rs:145`～`:162`（job 時窗＝launch→terminal） | **正式擷取把 conntrack `DESTROY` 以「銷毀時間」寫成獨立事件，判定端不與同五元組的 `NEW` 合併，造成系統性假 Violation。** TCP 正常關閉後 conntrack 進 TIME_WAIT（預設 120 s）才發 DESTROY；`join_connection_names` 會把較早的 ClientHello SNI 接到這列。情境：claude job 於 T 結束，最後一條 `api.anthropic.com` 連線的 DESTROY 在 T+~120 s → 不在任何 job 時窗、也不在 daemon 白名單 → `container_egress_verdict` 判 `Violation{job: None}`、doctor `UnexpectedEgress`；若時窗內恰有別的 job（例如 pi Vertex profile）則誤記到該 job。JEV 代理上游連線的 DESTROY 落在 `closed+500ms` 之外 → `proxied()` 失敗 → `JudgmentProxyBypass`。結果 F-EGR6／F-EGR13（blocker (t)）在真實流量下幾乎不可能 Clean。離線 `transform`（`:616`～`:670`）其實已把 NEW／DESTROY 合成單一 flow，live 路徑與之不一致；現有測試只放時窗內的 DESTROY（`m5_egress_provider/mod.rs:319`）。 | live decoder 只輸出 NEW（DESTROY 僅在找不到對應 NEW 時保留，時間取所屬 flow 起點），或判定端以五元組把 DESTROY 歸到其 NEW 的時間後再做時窗／代理比對；補「DESTROY 在 terminal 後 120 s」與「代理上游 DESTROY 在 closed 後」兩個反例。 |
| 4 | medium | `crates/thala-store/src/write/m5.rs:1188`～`:1197`（`resolve_isolation_incident` 的 retry 分支） | **已 launch attempt 的 `retry` 只寫裁決，不會產生新 attempt；claim 仍卡在 `JobRecoveryBlocked(Sandbox)`。** 情境：AgentExited 探針逾時 → `agent_exited/probe_error` 事故 → harvest 判 Missing、寫 `Failed(Sandbox)` → owner `trial isolation resolve --resolution retry` → 事故已裁決、`IsolationIncident` 解除，但 `latest_stage_failure` 仍回 Sandbox（Recovery::Blocked）→ 該 stage 繼續 `Blocked(JobRecoveryBlocked(Sandbox))`，要再走 M4 的 ResolveBlocked 提問才能前進。違反 10-29 ISO 定案「owner retry（新 attempt）／withdraw 原子」。這是 ISO-2 builder 裁量第 (2) 項，本審查不確認。 | retry 對已 launch attempt 也必須在同一交易讓 Core 可推導新 attempt（例如 facts 帶出「已 retry 裁決的 attempt」，`latest_stage_failure` 對其 Sandbox 失敗不再判 Blocked），並補端到端測試：事故 → retry → 下一輪出現同 stage 新 attempt。 |
| 5 | medium | `crates/thala-daemon/src/uid_lease.rs:396`（`replace_unlaunched_hold`）、`:1424`（`append_doctor_entry`）；`crates/thala-daemon/src/bin/thala-daemon.rs:545`、`:566`、`:724` | **ISO-4 未啟動清理失敗的 doctor（原因與持有時長）會在同一輪被整檔覆寫，實際上看不到。** `uid_lease::tick` 在 daemon 迴圈開頭（`tick_runtime`，`:545`）讀改寫 `daemon-doctor.json`；同一輪 `:566` 建立新的空 `doctor_entries`，`:724` `write_daemon_doctor` 整檔覆寫，`UidLeaseHeld` 條目隨即消失（`store_derived_doctor_entries` 也不推導它）。情境：清理步驟「終止 UID 程序」失敗 → stderr 有、doctor 無 → owner 只看到 UID 池滿。同時違反 rv5 #5「移除共用 doctor JSON 讀改寫」。單元測試 `m5_iso4_unlaunched_cleanup_failure_holds_uid_records_doctor_and_retries` 直接讀檔、沒有經過 daemon 迴圈，所以不會紅。 | 讓 `uid_lease::tick` 回傳要發布的 doctor 條目併入迴圈的 `doctor_entries`，或由 store 事實（已裁決未清理事故＋持有時長）在 `store_derived_doctor_entries` 推導；補經真 daemon 迴圈的測試。 |
| 6 | low | `crates/thala-daemon/src/trial_sampler.rs:565`～`:595`（`host_event_belongs_to`） | 樣本的 uid 是已知服務 UID（forge 23011 等，非租約）時被當成「無 owner」→ 事件保守記到全部 active job。情境：forge 以 UID 23011 連 `api.github.com`，取樣器已抓到該 socket（uid=23011），仍被歸到同時段每個 harness job → 各 job `Violation`。§9.3(2) 的「寧誤報」只適用「無法以 UID 區分」的事件。 | 樣本 uid 屬已知非 job 服務 UID 時視為非 job 事件（交容器層判定）；補 forge 樣本＋job 並行的反例。 |
| 7 | low | `docker/generate-default-config.py:127` | 容器預設設定只開 `egress_sampling`，沒有 §3 表列的 `egress_allowlist` 預設值；所有 harness job 的解析紀錄 hosts 為空，真流量（如 `api.anthropic.com`）一律 `Violation`，F-EGR9 須 owner 手填。另契約 `BTreeMap<HarnessKind, Vec<String>>` 無法表達 §9.3(2)「pi＝依 profile」。§13.5 第 16 列未列 WP8 為此檔擁有者，歸屬請編排者裁決。 | 補預設白名單（claude＝Anthropic、pi 兩 profile、copilot 依 SP3）並加測試；pi per-profile 需契約追補或記 §14.6。 |
| 8 | low | `crates/thala-daemon/src/harvest.rs:231`～`:250` | 非容器部署的 `AgentExited` 摘要由 Core 在 harvest 開頭才算，與 `BeforeHarvest` 幾乎同時，agent 結束到 harvest 之間的改動偵測不到；F-WSD1 測試直接呼叫 `record_checkpoint`，沒走真流程。試跑在容器內，影響限 Local。 | Local 部署在程序樹結束記錄點（monitor／rediscover）寫 `AgentExited`，或記 §14.6 已知限制。 |
| 9 | low | `crates/thala-daemon/src/isolation_run.rs:808`～`:864` | 由不可變探針列推導的 `IsolationLeak`（例如 BeforeAgent leak）在 owner 裁決、清理完後仍每輪重建，永遠無法清除；與同函式「事故 owner 裁決後不再列出」不一致，doctor 長期紅。 | 探針列推導的條目排除「已有對應且已裁決事故」的 job，或改成只由事故推導。 |
| 10 | low | `crates/thala-daemon/src/cli_m5/egress.rs:56`～`:61`、`:130`～`:162`；`scripts/container/thala-ctl.d/egress-capture.sh:703`～`:722` | stdin 上限 4 MiB（約 2 萬筆事件）且 host 端不分段，長 session 必定「超過大小限制」失敗；改成輪替 session 後，跨 session 的 job 只要與 session 首末事件部分重疊就會判定，capture 開始前的外連看不到卻可能判 Clean（gate job 無事件即 Clean）。 | host 傳入 session 起訖或分段，判定時要求 job 時窗完整落在擷取覆蓋內，否則記 `NoHostEvidence`。 |
| 11 | low | `crates/thala-daemon/src/worktree_digest.rs:438`～`:442`、`:465`、`:474` | 摘要編碼沒有長度前綴（symlink 目標為變長位元組、路徑用 `to_string_lossy`），可構造不同樹得到相同位元組串（例如延長某 symlink 目標並刪掉後一個檔），也會把不同的非 UTF-8 檔名混同。 | 每個欄位加長度前綴，路徑用原始 bytes。 |
| 12 | low | `crates/thala-daemon/src/isolation_run.rs:3`、`:14`、`:530`；`crates/thala-daemon/src/trial_sampler.rs:455` | 檔層 `#![allow(dead_code)]` 與「WP8-3 之前只由測試呼叫」註解已過時；`before_agent_allows_spawn` 無人呼叫（launch 用 `before_agent_refusal`），模組文件卻說它是閘；`classify_judgment_rows` 只被自己的單元測試用，是 domain 判定的分歧副本。 | 刪除死碼與過時註解，移除 blanket allow。 |
| 13 | low | `crates/thala-daemon/src/cli_m5/egress.rs:87`、`:88`、`:227` | provider host `api.typesafe.ai` 與 judgment UID `23013` 寫成字面值，沒有重用 domain／WP14 常數；一邊改另一邊不會跟著改。 | 改用共用常數。 |
| 14 | low | `crates/thala-daemon/src/cli_m5/isolation.rs:84`～`:113` | `trial isolation resolve` 沒有 owner 簽註綁定，被量測的主 agent 經 `thala-ctl exec` 就能自行解除 stop-the-line；§9.1(6) 寫的是「等 owner 裁決」。 | 要求 owner 簽註（比照 retract 的 `--signoff`），或記 §14.6 偏差。 |
| 15 | low | `crates/thala-daemon/src/isolation_run.rs:290`～`:318` | AgentExited 輸入把 HOME／worktree 頂層「全部現有名稱」加入 `expected_names`，超過 32 KiB 或遇到非 UTF-8 名稱即 `ProbeError::Input` → `probe_error` 事故 → 全域停派。agent 只要在頂層建大量或非 UTF-8 檔名，就能觸發停派（fail-closed，但 agent 可自行觸發）。 | 以「BeforeAgent 已證明無殘留」旗標取代逐名加入，或另立不受名稱數影響的歸因方式。 |
| 16 | low | `crates/thala-daemon/tests/m5_isolation_parallel/mod.rs:225`～`:234` | F-PAR9 fixture 仍從 Claude 表複製出一張 Copilot 表（只改 `credential_files`），不是 10-28 r65 裁決要求的「改用出貨表」；出貨表其他欄位的授予行為沒有驗到。 | 直接載入 `harness/copilot.json` 出貨表。 |
| 17 | low | `docker/tests/m5-isolation-egress.sh:44`～`:45` | WP18 入口只跑 F-EGR8、F-ISO11；F-PAR2／F-PAR9／F-ISO2／F-ISO3／F-ISO5（root）／F-EGR10～12（root）沒有任何 runner，只在檔頭註解寫手動命令，WP18 容易漏跑（且見 #2 目前跑必紅）。 | 入口補列全部 root fixture，並檢查實際執行數。 |
| 18 | low | `crates/thala-daemon/src/uid_lease.rs:164` | AgentExited 事故寫入失敗時 `?` 直接中止整個 `tick`，後面所有租約的回收、未啟動清理與 `cred_grant::retry_revoke` 都被拖住，直到該 job 的寫入恢復。 | 失敗只略過該租約（不寫清除標記）並記 stderr，繼續處理其他租約。 |
| 19 | low | `crates/thala-daemon/src/trial_sampler.rs:210`～`:217` | gate 的空白名單紀錄以 `HarnessKind::Codex` 佔位，與「codex job 且白名單為空」的列無法區分，報表端可能誤讀。 | 契約追補 local 變體或另立欄位；至少記 §14.6。 |
| 20 | low | `crates/thala-daemon/src/worktree_digest.rs:1`～`:15`；`crates/thala-daemon/src/bin/thala-fake-harness.rs`（`probe_peer_pid_unix`）；`crates/thala-daemon/src/isolation_run.rs:659`～`:677` | 未記錄的規格偏差：`tree_digest` 改為自算 sha256，不是 §6.6(6) 的暫存 index `git add -A`＋`write-tree`（理由合理：避開 job 可控 filter）；fake harness 以開 `/proc/<pid>/mem` 代替 §9.1(3) 的 `ptrace`；`/state`、attempt objects 暫標 `PeerSurface::Input`（程式內 spec_gap 註解）。 | 寫入 §14.6 偏差列（WP19 前）。 |

## 環境造成的失敗（不列為產品缺陷）

- `layout::tests` 8 支（非 root 時 owner 不是 0:0；以 root 跑同一執行檔 14/14 通過）。
- `skills::periodic_scan_tests::s9_6_*`：容器內沒有 `rsync`。
- `m5_pi_vertex` 3 支：容器內沒有 Node.js。
- `m5_egr_capture_lifecycle_start_stop_status_stub`：本環境 PID 1（`process_api`）不即時回收殭屍，`/proc/<pid>` 殘留；在 child subreaper 下重跑通過。
- `crash::s17f_k4_*`／`s17f_k11_*`（M4 測試）：在基準 `d7f25e6` 以同樣方式實跑同樣失敗，非本包造成。
- test-support 測試需讀 `/root/.rustup` 工具鏈（暫時把 `/root` 設 0711 後重跑）。
- `m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon`：需 `/opt/thala/bin/thala-isolation-probe`（只在容器內）。
- `skills::s9_4_job_home_contains_only_listed_credentials`（EPERM）：基準 `d7f25e6` 實跑同樣失敗。
- `worktree::s17f_worktree_intent_with_relative_root_creates_at_the_intended_path`：測試在 crate 目錄建暫存目錄，非 root 使用者不能寫 root 擁有的 repo。
- `release` 測試執行檔：超過本機每檔 20 分鐘上限（M4 長測試）。
- WP8 root fixture 另有 #2 的非環境缺陷。

## 對裁決的異議

無。（ISO-2 builder 裁量 (2)「已 launch attempt 的 retry 只寫裁決」不是編排者裁決，本審查不確認，列為 finding #4；裁量 (1)(3)(4)(5) 可接受。）

結論：需修正
