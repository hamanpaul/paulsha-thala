# m5-spec-writeback r7 雲端報告（WP4 回寫第 1 部分）

- 起點：`wt/m5-core/m5-spec-writeback` @ `3349ca7d8f75675cb830756ff8788c12aa8e1354`（與指定 HEAD 相符）
- 產出提交：`a4a85b6`（已推回 `wt/m5-core/m5-spec-writeback`，單一新 commit，只改 `docs/m5-spec.md`）
- 核對基準：WP4 合併提交 `f1681bf`（feature/m5-core）與本基準 `3349ca7` 的實際程式

## 做了什麼

只改 `docs/m5-spec.md`，不動程式、測試與 changelog。

1. §4.15a 末尾新增「#### WP4 實作期裁決（2026-10-22～10-30）」：子任務給的 19 則裁決一則一條，保留日期與編排者／owner 標記，刪掉 round／vendor／審查者模型名等派工細節。不屬 WP4 的子項只記錄責任。結尾附 WP4 追補的 store 簽章 code block：`start_suspension_if_none`、`resume_suspension`、`record_control_group_report`、`latest_control_group_report_unix`。code block 不含 `pub struct/enum/trait`，naming lint 白名單不變。
2. 依裁決同步改原條文，原文旁註「（實作期修訂，見 §4.15a WP4）」：
   - §1.7 第 1 項：build_id 改由 OCI revision label 推得。
   - §1.7 第 6 項：草稿判定、包絡參數合法性、Claude 換算基準。
   - §1.7 第 17 項：host 只送原始事實，DB 部分由 store facts 判定。
   - §4.8 code block：`TrialEnvelopeRecord.claude_kilo_tokens_per_basis_point`、`EnvelopeUsageView.model`，並更新 `account_exhausted` 與 `ExternalExhaustion` 的註解。
   - §4.13 DDL：`envelope_observations.model`，以及 `control_group` 保留列的註記。
   - §4.14 命令表：envelope 列的 `--control-group-stdin`、submit 列的旗標互斥與退出碼、host 列的 watch 600 秒與 stdin。
   - §4.16：「WP4 實作期變更」。
   - §4.17：I-ENV 的 fail-closed 規則。
   - §5.1 第 3 點：新增 (n) 包絡參數合法且涵蓋路由 roster。
   - §5.2：HostFacts stdin，以及 J13 在 J14 前用凍結草稿判定。
   - §9.6：Claude 換算、copilot Requests 計數、m5-owner-39 耗盡條件、fail-closed、單一 span／單交易恢復、對照臂 stdin。
   - §9.8：watch 預設 600 秒與對照臂 stdin。
   - §12.2 補充現有 fixture：F-FRZ1、F-PRE1、F-PRE3、F-PRE6、F-PRE7、F-ENV2～F-ENV5、F-ENV7。
   - §13.5：新增第 39～41 列，分別是 cli.rs submit、store additive API／0006 欄、throttle.rs／trial_sampler.rs／機械補欄。
   - §14.6：新增 WP4-01～WP4-08。
3. 既有 owner 裁決編號全部保留。WP4 合併時已寫入的「（實作期修訂，WP4 review7 …）」「WP4-L1」註記照現況保留，沒有改寫；那幾則屬後續第 2 部分子任務的範圍，本次不重複。

## 驗收命令結果

以非 root 使用者 `builder` 執行（toolchain 1.96.1 複製到 /tmp、`CARGO_HOME=/tmp/builder-cargo`、repo 暫時 chown 給 builder，跑完改回 root）。mingw 以 apt 安裝成功。

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | rc=0 |
| `cargo test -p thala-domain --test naming_lint` | 20 passed，rc=0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | rc=0 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | rc=0 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | rc=0 |
| `scripts/gates.sh . domain-deps` | rc=0（ALL_GATES_OK） |
| `cargo test -p thala-domain`（改動相關 crate：naming lint 讀規格） | 全部 ok，0 failed |

依 4b 未執行：
- `cargo test --workspace`（gates.sh 的 test gate）。
- `cargo test -p thala-daemon --features test-support --no-fail-fast`。
- thala-daemon 的任何 test target 與 `--lib`：本項沒有改 daemon 程式，daemon 測試也不讀 m5-spec.md。

這些由編排者本機以非 root 完整重跑。

## spec_gaps／與裁決不一致之處（依程式記錄，未改程式）

1. WP4-01：daemon 主迴圈的 5 分鐘包絡觀測還沒接上。`core_loop.rs::m5_trial_sampler_tick` 仍是空函式（屬 WP8）；現在只有 `trial envelope status`／`resume`（含 host watch）會觀測與自動暫停。
2. WP4-02：WP16 開工前 G7 寫「registry 由 store m5 facts 讀取」，但程式讀的是 J14 凍結包 `/etc/thala/m5-exit/issues.json`，以 digest 核對；讀不到或不符時用空清單（fail-closed），拒絕訊息也不會指出凍結包缺失。
3. WP4-03：resume 依裁決必須經 stdin 回報對照臂，但 host 沒有入口。`thala-ctl exec` 只對 `intervene unclassified` 附 `-i`，`thala-ctl m5` 也沒有 resume 子命令，結果經 thala-ctl 的 resume 一律關閘並 REFUSED。另外 `ops-log.sh` 的布林旗標清單缺 `--control-group-stdin`。
4. WP4-04：pair-run 的 copilot 用量解析裁定由 WP4／SP3 負責，但 `thala-ctl m5 pair-run` 仍是「尚未實作」（退出 2）。
5. WP4-05：`facts/m5.rs::load_envelope_observations` 沒有排除 `control_group` 保留列，遇到這種列會解碼失敗。目前沒有正式呼叫端，WP6 若要使用須先處理。
6. WP4-06：裁決寫 `start_suspension_if_none` 要「同交易關閘」，實際函式不碰閘門。手動與包絡暫停由呼叫端先關閘；`suspend_after_throttle` 開 span 時不關閘，要等下一次包絡觀測才關。
7. WP4-07：§1.7 第 17 項原列的 providers 列數、cost cap、四點路由與金鑰形狀，實際由 host 檢查後只併入第 3 項的 `jev` 判定，連帶讓第 3 項比「只報存在」嚴。host 還不送 WP14 的五項原始事實，所以第 17 項目前恆為 Fail。
8. WP4-08：Claude 換算的 `trial_used_basis_points` 口徑。程式先算出週額度 bp 用量，再換算成占上限的萬分比；對上限的判定與裁決一致。

不在本次裁決清單內、只回報不改規格：

9. `trial_freeze.rs` 的 `MUTATING_COMMANDS` 寫成 `exec trial suspend`／`exec trial resume`，與 WP5 第 19 條的真實路徑 `exec trial envelope suspend`／`resume` 不一致，只影響 install 時的 command_map 提醒。
10. freeze install 成功只輸出 `OK freeze= taxonomy= price=`，缺 J14 成功訊號列出的 `rc=`／`route=`／`trial=`。
11. §5.1 (i) 仍寫「RC image label `source_tree`」，install 實際用容器 env `THALA_BUILD_SOURCE_TREE`（程式註明與 revision label 同源）。
12. `trial_preflight.rs` 的 `HostFacts.judgment` 註解寫「第 15 項（憑證）」，實際用在第 3 項。
13. 裁決原文只寫「照修」、沒有內容的子項沒有展開成條文：第五次審查 #1、#3、#6、#10、#12、#13、#15 與 #5 (d)。

## 未完成項目

- WP4 回寫第 2 部分（review7、WP4-L1、rv6 等其餘裁決）由後續子任務接續同一小節。§13.5 由第 42 列起編，§14.6 由 WP4-09 起編。
- 上列 spec_gaps 1～8 需要編排者裁決或由負責包（WP8、WP14、WP6、WP19）處理。
