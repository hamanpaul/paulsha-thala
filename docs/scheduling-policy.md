# 調度策略資料（M6 WP-B0）

格式見 `crates/thala-domain/src/scheduling.rs`，範例 `config/scheduling.json`。依據設計 `docs/m6-design/wp-b0-dynamic-scheduling.md` §3.1。

- `models[]`：`agent_model`、`tier`、`evidence_source`、`evidence_revision`（不得空）、`personas[]`。模型不得重複。
- `role_min_tier`：planner 至少 tier3、builder 至少 tier1（owner 2026-12-05 裁決）；reviewer 必須嚴格高於 builder。
- `profiles.{fast,balanced,stable}`：每個角色的 `tier_order_per_role`（非空、不重複）與 `same_tier_order`。
- `subscriptions`：`max_used_pct`（1..=100）與依序比對的 `concurrency_rules`（`remaining_gte_pct`／`expires_within_secs` 至少一個，`slots`>0）。
- `digest`：canonical JSON 的 SHA-256，同內容同 digest。

**範例值未核定**：三個 profile 的偏好、守門線與動態格數 owner 尚未核定，`config/scheduling.json` 只是範例，不得作為正式環境預設。本資料尚未接到選模；設計中「超出 adapter 支援範圍」的交叉驗證留待接線。
