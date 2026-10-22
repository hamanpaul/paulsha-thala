# M5 量測凍結（樣板）

> 本檔是 WP0（`m5-skeleton`）提供的**人話樣板**，供 owner 審閱。凍結的是**口徑**，不是結果。
> 依規格 §5.1 第 1 點，編排者依 §14 的 A 組答案產生機器可讀的 `docs/m5-exit/freeze.json`，
> 與本檔內容必須一致。欄位值在 owner 裁決前一律留空（`待填`），不得由實作者代填。

## 凍結項目

| # | 項目 | 規格來源 | 值（owner 填） | 摘要／digest |
|---|---|---|---|---|
| 1 | 分類表（counted_kinds） | §5.1 | 待填 | 待填 |
| 2 | cohort 規則 | §5 | 待填 | 待填 |
| 3 | wall 時鐘（含扣除上限） | §5 | 待填 | 待填 |
| 4 | 統計定義 | §5 | 待填 | 待填 |
| 5 | 價格表 digest | §4.5、§5.5 | 待填 | 待填 |
| 6 | 對照組 schema 與分層規則 | §4.5 | 待填 | 待填 |
| 7 | 包絡（trial envelope） | §4.6 | 待填 | 待填 |
| 8 | 路由版本（route_version） | §4.2 | 待填 | 待填 |
| 9 | tier 表（tier_set_digest） | §10 | 待填 | 待填 |
| 10 | 命令映射表（command_map） | §4.14 | 待填 | 待填 |
| 11 | issue 登記 digest | §5 | 待填 | 待填 |
| 12 | lane／skip 上限（lane_caps、skip_cap） | §4.2、§4.3 | 待填 | 待填 |
| 13 | break-glass 門檻 | §0.10（m5-owner-8） | 待填 | 待填 |
| 14 | target 三分支與 base commit（`trial_branch`、`inject_branch`、`evidence_branch`） | §4.14 | 待填 | 待填 |
| 15 | hot upgrade 子集（rc_subset_fixtures） | §4.2 | 待填 | 待填 |

## 凍結的前提條件

- 凍結只能 `install` 一次為 active；變更必須 `supersede`（active 1→0 一次），不得原地改寫。
- `install` 時驗證 digest、`counted_kinds`、`TAXONOMY_REVISION`、價格表與 issues digest、RC build-id、
  `route_version` 與 copilot 狀態（§4.14）。
- 凍結有效期間不得以 `--smoke` 提交 claim（§4.14）。

## 簽署

| 角色 | 簽署者 | 日期 | 備註 |
|---|---|---|---|
| owner（口徑審閱） | 待填 | 待填 | 待填 |
