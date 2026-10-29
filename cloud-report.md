# m5-trial-gate r80 雲端報告（WP4 review7 #4：preflight 證據綁定凍結）

## 結論：完成，已提交並推送 `wt/m5-core/m5-trial-gate`

- 起點 HEAD＝`07a09c55cb63cd58cd0833bacca79cd4dc553cf2`（與任務書相符）；新 commit＝`3a56cc63b3d3d348b4f23c7b8f8c9bfef8ea0ec5`（單一 commit）。
- 依 10-30 續派裁決 (1)～(6) 全部實作；唯一的測試失敗屬環境因素（見「驗收」）。

## 做了什麼

1. **install 要求 ready preflight**（`cli_m5/trial_freeze.rs`）：離線檢查新增 `check_preflight`。取凍結檔同目錄、檔名合 `preflight-YYYYMMDDTHHMMSSZ.json` 的字典序最大者（不用 mtime）。以下任一情況都 `REFUSED`（退出 3、不寫列），訊息附「先在 host 執行 J13 `thala-ctl m5 preflight` 至全項 PASS」：
   - 沒有證據；
   - 讀不到或解析失敗；
   - `ready` 不為 true，或與 `evaluate_readiness(checks)` 不一致；
   - `build_id != Some(rc_build_id)`。
2. **`ReadinessView.build_id: Option<BuildId>`**（domain `trial.rs`）：serde default，None 時不序列化。preflight 由 HostFacts 的 build_id 填入（`trial_preflight.rs`），`sanitized` 保留此欄。
3. **`OperatorActionRecord.preflight_digest: Option<String>`**（domain `intervention.rs`）：serde default，None 時不序列化。
   - `ops.rs::ops_action_hash` 只在 Some 時把該鍵放進 payload。
   - 各處 struct literal 機械補 `preflight_digest: None`（`intervention.rs` 測試、`ops.rs` 測試、`m5_interventions_audit.rs` 兩處）。
4. **ops hook**（`ops-log.sh`）：只在 command＝`exec trial freeze`、pos[3]＝`install`、恰一個 `--file` 且以 `/etc/thala/` 開頭時計算。
   - 該值固定對應到 `$THALA_HOST_ROOT/config/`；任一路徑段為 `""`、`.`、`..` 就不對應。
   - 取該目錄最新 preflight 證據（與 install 同一選法），計算 sha256 寫進 `preflight_digest`。
   - 旗標值不入列；其餘列的 payload 不變。
5. **m5.sh preflight**：`THALA_HOST_ROOT` 有設定時，把同一份 `preflight-<ts>.json` 以 0644 另寫一份到 `$THALA_HOST_ROOT/config/m5-exit/`。FAIL 也照寫；寫入失敗時 `FAILED`，退出 4。正本仍在 `docs/m5-exit/`。
6. **submit 登記清單來源**（`cli.rs`）：改讀 `/etc/thala/m5-exit/issues.json`。digest 核對與 fail-closed 不變；不再讀受管 repo 的 evidence 分支。
7. **規格**（`docs/m5-spec.md`）：以下三處都旁註「（實作期修訂，WP4 review7 #4）」：
   - J14 列改為 config bind 流程與新的拒絕條件；
   - §4.4 `OperatorActionRecord` code block 加欄；
   - ReadinessView code block 加欄。

## fixture（先紅後綠）

| fixture | 實作前（紅） | 實作後 |
|---|---|---|
| `m5_frz_install_requires_ready_preflight_matching_build`（m5_trial_gate.rs） | 「沒有 preflight 證據 應 REFUSED（退出 3）」，實際安裝成功 | ok |
| `m5_ops_hook_freeze_install_records_preflight_digest`（m5_ops_hook_scripts.rs） | install 列 `preflight_digest` left None／right Some(sha256) | ok |
| `m5_wp4_l1_cli_submit_applies_registry_order_under_freeze`（改寫：config bind 正反例，evidence 分支的清單不採用） | 「只有 evidence 分支的清單 應 REFUSED」，實際退出 0 | ok |
| `m5_pre4_host_script_output_has_no_credential_stub`（加斷言：config bind 副本逐位元相同、0644） | 副本 NotFound | ok |

各 fixture 涵蓋的情境：

- **install fixture**：
  - 無證據、檔名不合格 → REFUSED；
  - build-id 不符、缺 build-id、ready 與 checks 不一致 → REFUSED；
  - 真 J13 FAIL 輸出 → REFUSED；
  - 舊 ready 新 FAIL → REFUSED；
  - 沒有 build_id 的 HostFacts → 證據不帶該鍵；
  - 真 J13 全 PASS 輸出為最新 → OK。
  - `FreezeBundle` 預設寫一份 build-id 等於凍結 rc_build_id 的合格證據，既有 install 測試的意圖不變。
- **hook fixture**：
  - install（`--file X` 與 `--file=X` 兩種寫法）帶正確 sha256，且取的是最新檔（不合格的檔名忽略）；
  - 以下情況都不帶 digest：submit、supersede、無證據目錄、非 `/etc/thala/` 路徑、含 `..` 的路徑；
  - 每列通過 hash 定義驗證，`audit_ops_file` 為 Clean。
  - 突變驗證：拿掉 Rust 端 `ops_action_hash` 對 Some 的處理，同一測試轉紅（ChainBroken），已還原。

## 驗收（以非 root 使用者 builder 執行）

- `cargo fmt --all -- --check`：通過。
- clippy：以下五條全部通過（mingw 已安裝，Windows 兩條有執行）。
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings`
  - `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings`
  - `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
  - `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
- `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`：通過。
- `cargo test -p thala-domain`：30 個 suite 全綠（含 naming_lint）。
- thala-daemon（`--features test-support`）：
  - m5_trial_gate 116/116
  - m5_ops_hook_scripts 24/24
  - m5_thala_ctl_scripts 17/17
  - m5_interventions_audit 70/70
  - m5_sync_creds 5/5
  - m5_concurrency_queue 9/9
  - m5_tier_selection 22/22
  - cli 37/37
- thala-daemon 預設 features：m5_ops_hook_scripts、m5_thala_ctl_scripts、m5_sync_creds 全綠。
- `--lib`：test-support 582 passed、1 failed；預設 534 passed、1 failed。
  - 失敗的是同一個 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`。
  - 原因是 `sync-skills.sh: rsync: command not found`：雲端映像沒有 rsync，依網路限制未安裝。屬環境因素，與本項無關。
- 未執行：`cargo test --workspace` 全包、`cargo test -p thala-daemon --features test-support --no-fail-fast` 全包（依 4b，由編排者本機完整重跑）。
- 環境：中途磁碟配額用盡，刪除了 `target/x86_64-pc-windows-gnu` 與 `target/debug/incremental`（可重建的建置產物）後繼續；Windows 檢查在刪除前已完成，之後沒有再改程式。

## spec_gaps

1. 測試替身環境變數 `THALA_TEST_M5_EXIT_DIR`：只在 test-support 生效，讓 submit 測試不讀真實的 `/etc/thala`；沿用 cli.rs 內 `THALA_TEST_CONFIRM_ABSENT_SCAN` 的前例。規格的非型別名稱清單沒有這個名稱，請追認。
2. §5.2「digest 寫進凍結後第一列 ops.jsonl」與實作的「install 那一列本身帶 digest」字面不同；依授權範圍未改 §5.2 條文。
3. 依裁決 (iii)，報表與 exit-gate 都不驗 `preflight_digest`；`--file` 不在 `/etc/thala/` 下時，install 仍會驗證據，但 ops 列不帶 digest。
4. 證據只綁 build-id，沒有綁凍結 digest。preflight 評估的是 host `docs/m5-exit/freeze.json` 草稿，install 讀的是 config bind 的副本；兩份是否一致只靠 install 的 digest 檢查，沒有比對到證據。
5. install 額外要求證據的 `ready` 與 `evaluate_readiness(checks)` 一致（防手改 ready），比裁決字面嚴格。
6. §12 總表尚未列入兩個新 fixture；`docs/m5-measurement-freeze.md` 與 J14 runbook 沒有更新（不在授權內）。
7. `THALA_HOST_ROOT` 未設時 preflight 不寫 config bind 副本，install 會因找不到證據而 REFUSED（fail-closed）。

## 未完成項目

- 無（本項範圍內）。全包測試由編排者本機非 root 重跑。
