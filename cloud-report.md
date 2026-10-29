# m5-trial-gate r78 雲端報告（WP4 review7 #3：issue 登記下限與 preflight 第 10 項）

## 結果
- 起點 HEAD＝37112086a4b6eec35b5694d6214d147e1e36fddf（相符）；新 commit 已推到 `wt/m5-core/m5-trial-gate`。

## 做了什麼（依編排者 10-30 裁決，落實 m5-owner-43）
- (a) `trial_freeze.rs`：刪除 `ISSUE_REGISTRY_MIN`；新增 `pub(crate) fn issue_registry_minimum`＝凍結 `min_cohort_items`＋`skip_cap`，`check_issue_registry` 改讀凍結值（REFUSED 訊息列出算出的下限）。
- (b) `trial_preflight.rs`：第 10 項抽成 `issue_supply_readiness`：m5-cohort open 集合＝issues.json 登記集合、數量 ≥ 凍結（或草稿）下限、登記與 m5-control 清單交集為空；HostFacts 新增 `control_issues`（缺＝FAIL）；無凍結／草稿＝FAIL。
- `scripts/container/thala-ctl.d/m5.sh`：host 另以 `gh issue list --label m5-control --state all` 採集對照臂清單（gh 失敗不送 → fail-closed）；issue_supply 補救說明同步。
- (c) 測試（先紅後綠；紅燈訊息為「issues 登記少於 12 筆」與 HostFacts 拒收新欄位，7 個測試失敗）：
  - `m5_iss5_owner43_six_issue_registry_installs_and_lower_bound_reads_freeze`（6 筆可裝、5 筆 REFUSED）
  - `m5_iss1_owner43_registry_submits_in_order_without_skip`（#7→#18 依序提交不需 skip；對照臂 6 個以 cohort 提交皆 REFUSED）
  - `m5_pre1_issue_supply_owner43_registry_matches_cohort_and_excludes_control`（正例 PASS 且 ready；反例：5 筆、登記含 m5-control、集合不同、缺 m5-control 清單、他 repo 鍵、無凍結）
  - 既有 `m5_iss5_registry_entry_requires_base_commit_and_reproduction` 的「少於 12 筆」案例改為下限 9 的邊界（9 可裝、8 拒）與提高凍結值後 12 筆也拒；collector 測試補 m5-control 查詢；thala-ctl 測試補「gh 無輸出時不送」斷言；單元測試把 IssueSupply 列入需凍結的覆寫清單。
- docs：§5.1 第 3 點 (e)、§1.7 第 10 項改寫並旁註「（實作期修訂，m5-owner-43 連帶，WP4 review7）」。

## 驗收命令（以非 root 使用者 builder 執行）
- `cargo fmt --all -- --check`：通過
- `cargo clippy -q --workspace --all-targets -- -D warnings`：通過
- `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings`：通過
- `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings`：通過
- `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings`：通過（已裝 mingw）
- `cargo check --workspace --target x86_64-pc-windows-gnu`：通過
- `scripts/gates.sh . domain-deps`：通過
- `cargo test -p thala-daemon --features test-support --test m5_trial_gate`：115 passed
- `--test m5_thala_ctl_scripts`：17 passed；`--test m5_ops_hook_scripts`：23 passed
- `cargo test -p thala-domain --test naming_lint`：20 passed
- `cargo test -p thala-daemon --features test-support --lib`：582 passed、1 failed——`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` 失敗原因為容器缺 `rsync`（`rsync: command not found`），屬環境因素，與本項無關（skills.rs、sync-skills.sh 未動；依規定未另行 apt 安裝）。

## 未執行
- 整包 `cargo test --workspace` 與 `cargo test -p thala-daemon --features test-support --no-fail-fast`（依 4b 由編排者本機完整重跑）。

## spec_gaps
1. 為落實 (b)「登記含 m5-control → FAIL」需要 host 事實：新增 HostFacts 欄位 `control_issues` 並改 `m5.sh`（WP4 擁有的檔，但不在本項「要改」清單）；請編排者追認此 stdin 欄位與 gh 查詢（`--state all --limit 100`）。
2. §5.3 第 1 點（「開 ≥12 個」）與第 4 點（「登記 12 筆、最低 8」）仍是 m5-owner-43 前的文字，本項未改，請編排者同步。
3. 第 10 項沿用既有寫死的受管 repo 名（`hamanpaul/paulsha-thala`），未改讀凍結 `source_repo`；如需改讀請另裁。
