# m5-report-benchmark r24 雲端報告（WP6-18：pair-run 一次性容器主體）

- 起點：`5fddf4b6fde9b730d979e23a8c6ec49e53a20842`（相符）
- wt 分支新 commit：`ee8d68b7b23218322fe243299dc0c5467af36728`（`wt/m5-core/m5-report-benchmark`，只有一個 commit）
- 改動檔（2 檔，皆新檔）：`scripts/container/thala-ctl.d/m5-pair-run.sh`、`crates/thala-daemon/tests/m5_pair_run_script.rs`
- 未改 m5.sh 分派、未新增 changelog、未新增 pub 型別或 store API。

## 做了什麼

`thala_ctl_m5_pair_run --issue N [--pair-of M] --harness H --model M [--merge-strategy merge_commit|squash|rebase]`：

1. **讀凍結**：`thala_ctl_exec_raw trial freeze status` 的既有輸出以正規式解析（`none` → REFUSED；格式不符 → FAILED）。`base_commit`、`source_repo`、`route_version` 取自 `$THALA_M5_EVIDENCE_DIR/freeze.json`，並要求它的 `freeze_digest`、`rc_build_id` 與三分支都等於 active 凍結（不符 → REFUSED）。見 spec_gaps 1。
2. **路由**：harness／model 必須是凍結路由的 builder（同 `route_roster`：claude-haiku-5-5、pi gemini-4-argon；`full` 才含 copilot mai-code-1.1-flash），否則 REFUSED。
3. **RC image**：取執行中容器的 image id（`sha256:` 形式，不用 tag）。由 source tree label 推得的 build-id 必須等於凍結的 `rc_build_id`，否則 REFUSED。
4. **一次性容器**：`docker run --rm --entrypoint bash --user <uid:gid> --read-only --cap-drop=ALL --security-opt no-new-privileges`，只有一個 `--mount type=bind,...,dst=/scratch`，不掛受管 repo、state 或其他 volume。容器內依序：
   - 從 `https://github.com/<source_repo>.git` 唯讀 clone 到 scratch，detach 到 base，驗 `base^{tree}` 等於 RC source tree（不符 exit 3 → REFUSED），然後**移除 remote**；
   - 從 base 釘住 gate 定義 `scripts/gates.sh`；
   - 以映像內 harness 定義的 `launch_argv` 跑 subagent，事件輸出到 `out/events.jsonl`；
   - 殘留變更 commit 後，以指定 strategy 合進停在 base 的 scratch target；
   - 在合併結果上跑 `gate.sh <repo> all`，不過就退回 base（`scratch_merged=false`）。
   - 腳本任何地方都沒有 push，也不 fetch 回受管 repo。
5. **raw 與 digest**：事件檔原樣存成 `control-group/raw/<pair>.direct-subagent.jsonl`，sha256 寫進 `raw_usage_digest`。token 欄依缺口 11 暫行留 0，`usage_source=unobservable`；shell 不重寫解析。
6. **樣本**：寫 `control-group/<pair>.json`（ControlSampleRecord 形狀，測試以 serde `deny_unknown_fields` 反序列化驗證），記 `/proc/loadavg` 起始值。同一配對已有樣本 → REFUSED，不覆寫也不重跑。
   - `<pair>` 與 `report/usage.rs` 讀回的檔名同規則（repo 的 `/` 換成 `#`）。
   - 有 `--pair-of M` 時 `pair=M`、`control_issue=N`；沒有時 `pair=N`、`control_issue=null`。
7. 輸出首行 OK／REFUSED／FAILED，錯誤訊息只用相對檔名，不含憑證或絕對路徑。`THALA_M5_EVIDENCE_DIR` 未設 → USAGE（exit 2）。scratch（含暫置憑證）結束即刪。

## 測試（TDD）

- **先紅**：實作前 9 個測試都因 `thala_ctl_m5_pair_run: command not found`（exit 127）失敗。
- **再綠**：實作後 9 個全過。
- **做法**：fake docker（PATH stub）記錄 argv，並在 host 上照跑容器內腳本，只把 `/scratch`、GitHub URL、映像內路徑替換成 tempdir fixture，所以 clone／gate／merge 都是實跑。
- **F-BM9 腳本部分** `x7_control_arm_same_integration_gate_and_scratch_merge`：
  - docker run 帶 `--rm`、image 為 id 形式、唯一掛載是 scratch，沒有 state／git volume；
  - 容器命令含 gate 與 merge，不含 push；
  - fake harness 嘗試推送失敗，origin 的 refs 不變；
  - docker exec 只用於 freeze status；
  - 樣本與 raw 寫入 evidence 根，digest 相符。
- **反例**：`m5_pair_run_gate_runs_pinned_definition_not_mergeability` — merge 乾淨，但 subagent 竄改工作分支上的 gate，被釘在 base 的 gate 判為不過，`scratch_merged=false`（squash strategy、無 `--pair-of`）。
- **其他**：缺 evidence 根、參數錯誤、凍結格式不符／none／與凍結檔不符、路由外 model、NoCopilot 排除 copilot、image 非凍結 RC／非 id 形式、樣本已存在、容器內 base tree 不符。
- **變異檢查**：把 gate 改成恆過、保留 origin remote，兩種改法各有 1 個測試轉紅（檢查完已還原）。

## 驗收命令結果（以非 root 使用者 builder 經 runuser 執行 cargo）

| 命令 | 結果 |
|---|---|
| `bash -n scripts/container/thala-ctl.d/m5-pair-run.sh`（另對容器內腳本 `bash -n`） | 通過 |
| `cargo fmt --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過（已裝 gcc-mingw-w64-x86-64） |
| `cargo check --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-daemon m5_pair_run_script` | 9 passed（其餘 target 0 個被選中） |
| 相關 test target：m5_pair_run_script／m5_thala_ctl_scripts／m5_ops_hook_scripts／wp14d_r4_scripts／wp14d_r9_scripts／wp14d_scripts | 9／17／24／7／3／7 全過 |
| `cargo test -p thala-daemon --lib` | 572 passed、1 failed、1 ignored（見下） |

`--lib` 唯一的失敗是 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`（`FAILED sync-skills 複製失敗`）。原因是雲端環境沒有安裝 `rsync`，而 `sync-skills.sh` 用它複製。暫時移走本項新檔後重跑，同樣失敗，所以判定為環境因素，與本項無關。依第 5 點網路限制，沒有安裝 rsync。

**未執行**（依 4b，由編排者本機完整重跑）：
- `cargo test --workspace`
- `cargo test -p thala-daemon --features test-support --no-fail-fast`
- `scripts/gates.sh` 整體
- policy_check
- 真實 docker／root／真憑證

## spec_gaps

1. **`trial freeze status` 沒有 base_commit 與 RC image**。既有輸出只有 freeze digest、rc_build_id、三分支、installed_unix。
   - 本項的偏差：base_commit 與 route_version 改讀 evidence 的 `freeze.json`，以 freeze_digest／rc_build_id／三分支綁定 active 凍結；RC image 取執行中容器的 image id，再以 build-id 核對；容器內另驗 `base^{tree}`。
   - 請裁決：是否改讓 status 印出 base_commit（WP4 檔，不在本任務範圍）。
2. **hot upgrade 後的 build**：執行中 image 的 build 一旦不等於凍結的 `rc_build_id`，pair-run 就 REFUSED。規格沒說 hot upgrade 後對照臂該用哪個 build。
3. **缺口 11**：編排者已授權 `thala exec m5 parse-usage --harness H`，但該 CLI 尚未實作，也不在本任務的兩檔內。
   - 本項暫行 Unobservable＋0。claude 的 raw 可解析時，WP6-4 會判 (u) 擋定稿（屬預期的 fail-closed）。
   - CLI 交付後，pair-run 需改為呼叫它。
4. **CLI 旗標未列於 §4.14**：`--harness`、`--model`（任務註明「由參數給」）與 `--merge-strategy`（預設 merge_commit）。規格只寫「相同 strategy」，沒寫來源，需補記。
5. **整合 gate 定義未明寫**：暫以 base 上的 `scripts/gates.sh <repo> all`，釘在 base。
6. **憑證**：「只掛 scratch」之下，由 host 從 `$THALA_HOST_ROOT/creds` 把 harness 憑證暫置到 scratch HOME（0600，結束即刪）。pi Vertex 的 `GOOGLE_CLOUD_PROJECT`／`LOCATION`（provider_env）沒有傳入。
7. **clone 來源**：容器不掛受管 repo，所以從 GitHub 唯讀 clone，不帶 token；private repo 會 FAILED。
8. **任務文字**：以 host `gh issue view N --json title,body` 組成，規格未定。
9. **reviewer 複驗與 size_bucket 不在 (1)～(6)**：樣本暫寫 reviewer 空字串、`first_review_passed=false`、`size_bucket=""`、`regression_found=null`，並在 notes 註明。
10. **harness 執行沒有逾時上限**，規格未定。
11. **roster 重複**：路由 builder 清單在 shell 重複了 `trial_preflight::route_roster`。

## 未完成（後續子任務）

- m5.sh 的 `pair-run` 分派
- 兩臂包絡檢查（F-BM6）
- 容器內實跑的 `docker/tests/m5_pair_run.py`

以上三項歸 WP6-20。
