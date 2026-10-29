# m5-isolation-egress r86 雲端報告（ISO-6 owner CLI）

- 起點 HEAD：`3d825f655dd3f02f5b387d4f442b5eaac75e6782`（相符）
- wt 分支新 commit：`878658d0e13a8363556c98be5ae6b1ec6548c548`

## 做了什麼

1. `crates/thala-daemon/src/cli_m5/isolation.rs`（新子檔）：
   - `thala trial isolation resolve --incident <id> --resolution retry|withdraw --note <text>`：只呼叫 ISO-2 的
     `thala_store::write::resolve_isolation_incident`（retention 用 `config.retention_secs`，同 cancel）；不做 root 動作、
     不改 exec-root 白名單。輸出 JSON `{incident, resolution, resolved_seq, 訊息}`；重送相同裁決輸出相同、不寫入。
   - `thala trial isolation list`：唯讀，同一 snapshot 讀 `load_isolation_incidents` 與裁決／清理旁表，
     輸出 `{incidents:[{incident, job, claim, phase, kind, reason, detected_unix, detected_seq, resolution|null, cleanup|null}]}`。
   - 錯誤碼：缺參數／未知裁決值／空 note／不安全 incident id → 2；store `REFUSED`（未知 incident、相反裁決、
     claim 已結案不收 retry）→ 3（stderr 先印原因）；維護中 → 3；其餘 store 錯 → 4。
2. `cli_m5/mod.rs`：`trial` 第一個參數為 `isolation` 時分派到 `isolation::run`，其餘照舊交 `egress::run`
   （egress-verdict 與 stdin 契約不變）；`mod isolation;` 與 Trial 說明文字。
3. `scripts/container/thala-ctl.d/ops-log.sh`：`exec trial isolation resolve|list` 記成完整末層動作；
   其他位置參數不入命令名；旗標只記名稱（`--note` 內容不記）。
4. 測試 `crates/thala-daemon/tests/m5_iso6_isolation_cli.rs`（9 個，filter `m5_iso6`）：重送冪等、相反裁決、
   未知 incident、缺參數／非法值（12 種）、withdraw 結案且 decision_clock.op_id＝THALA_OP_ID、list 輸出與不寫入、
   trial 分派不吞 egress-verdict／stub；ops hook 兩項（不記 note、`--note=` 形式、list、未知位置參數）。
   先紅：實作前 8/9 失敗（CLI 退出 2「尚未實作」；hook 記成 `exec trial isolation`）。

## 驗收命令（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy -q --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過（已裝 mingw） |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `bash scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |
| `cargo test -p thala-daemon --test m5_iso6_isolation_cli`（含／不含 test-support） | 9 passed |
| 相關 target：m5_ops_hook_scripts 22、m5_interventions_audit 70（test-support）、m5_egress_verdict_cli 13、m5_gate_egress_cli 2、m5_egress_verdict_scripts、m5_exec_root_scripts、m5_sync_creds、lint、cli、m5_isolation_egress 53（test-support） | 全過 |
| `cargo test -p thala-daemon --lib`（含／不含 test-support） | 617／569 passed，1 失敗（環境） |
| `m5_egress_capture_scripts` | 13 passed，1 失敗（環境） |

環境因素失敗（與本項無關、檔案未改動）：
- `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：容器無 `rsync`（`sync-skills.sh: rsync: command not found`）。
- `m5_egr_capture_lifecycle_start_stop_status_stub`：容器 PID 1（process_api）不回收孤兒，stop 後 `/proc/<pid>` 殘留 zombie（已以 `ps` 確認 `Z` 狀態、PPID 1）。
- 首輪 repo 為 root 擁有時 layout 8 項失敗（`owner()` 取 cwd 擁有者）；repo chown 給 builder 後全過。

未執行（依 4b）：`cargo test --workspace` 全量、`cargo test -p thala-daemon --features test-support --no-fail-fast` 全量。

## spec_gaps

1. **incident 值未寫入 host ops.jsonl（不同意此子項，理由）**：§6.4(1)／F-AUD5 只記命令名、旗標名與 claim id、
   不記旗標值；`OperatorActionRecord` 為 `deny_unknown_fields` 的凍結型別（WP1），加欄位需新契約；塞進 `command`
   會使 `command_map` 的完全比對永遠落空，塞進 `claim` 會破壞 `intervene unclassified` 的 claim 綁定。本輪改以 op_id
   追溯：hook 對 resolve 傳 `THALA_OP_ID`（測試驗證帶 op_id 的容器呼叫含該 incident），withdraw 的撤回 decision
   由 store 寫 `decision_clock.op_id`（測試驗證）；**retry 只寫 `isolation_incident_resolutions`，該表無 op_id 欄**，
   op_id→incident 無持久連結。需編排者裁決：(a) WP1／WP5 給 `OperatorActionRecord` 加欄位＋§6.4 寫回；或
   (b) WP2／WP3 給 resolutions 加 op_id 欄與 store 參數。
2. `exec trial isolation list` 是唯讀 CLI，但 §6.4(2) 唯讀白名單未列，hook 依規格仍記 `mutating=true`；
   凍結期間每次 list 都產生待分類 op。建議 §6.4(2) 補列（或改名 `status`）。
3. `command_map`（`docs/m5-measurement-freeze.md`）未列 `exec trial isolation resolve`／`list`，目前為未列命令、預設計入；
   是否映射為空集合（自身已有紀錄）由 owner／編排者決定。
4. §4.14 CLI 表與 README 未列 `trial isolation resolve|list`；docs 只由編排者／WP19 修改，需寫回。
5. 新子檔 `cli_m5/isolation.rs`：本項只列 `cli_m5/mod.rs`；依 mod.rs 既有「各包在本模組新增子檔」慣例與 §4.16
   `cli_m5/*.rs` 放置，如需改併入 mod.rs 或 egress.rs 請指示。

## 未完成項目

- 上列 spec_gap 1 的 retry 持久追溯（需新契約，未自行擴張）。
