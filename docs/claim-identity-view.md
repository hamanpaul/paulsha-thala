# claim 身分欄位（status／next-step view，issue #62 N1）

`ClaimStatusView` 與 `DerivedViewRecord` 帶出 claim 的身分，讓 consumer 能把 claim 對應到 repo、issue 與父子關係。

| 欄位 | 來源（claims 表／型別） | 語意 |
|---|---|---|
| `repo` | `claims.repo`（`Claim.repo`） | claim 所屬 repo |
| `workflow_identity` | `claims.workflow_identity`（`Claim.workflow`） | workflow 內容摘要 |
| `workflow_kind` | 推導該 view 時使用的 `Workflow.kind` | workflow 種類（snake_case） |
| `target_branch` | `claims.target_branch` | 目標分支 |
| `issue` | `claims.issue_ref` | 對應 issue；沒有則省略 |
| `parent` | `claims.parent_claim_id` | 父 claim；沒有父 claim 時省略 |
| `root` | `claims.root_claim_id` | 根 claim（自身為根時等於自己的 id） |

- 全部是 additive、optional（`#[serde(default, skip_serializing_if = "Option::is_none")]`）。
- Core 在 `derived_view_for` 寫入 view 時從同一份 `ClaimFacts` 帶出；monitor 的 status 只複製 view 的值，沒有新增推導邏輯。
- 已寫入的舊 view（沒有這些欄位）可正常反序列化，欄位為 None；它們會在該 claim 下一次被 Core 重新推導並寫入時補上，不做 migration、不回填。
- `facts_unavailable_projection` 這種無法載入 facts 的診斷 view 不帶身分欄位。 終局 view（Core 結案、級聯結案後寫入）已載入完整 facts，會照 store 填入身分欄位。
- 協定版本維持 3：#63 第一部分已把 monitor 協定與 `MONITOR_WIRE` 提高為 3，且協定 3 尚未隨任何 release 發布，#63 與 #62 同版出貨時合併為一次升版；本次欄位屬同一次升版，協定 3 的請求即可讀到。
