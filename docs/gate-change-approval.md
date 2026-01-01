# gate 變更核准（ApproveGateChange）

issue #31：gate 自我修改時 Core 產生 `Question::ApproveGateChange { gate, candidate }` 並擋住後續。
先前 `decision_for_answer` 對 Approve 回「目前狀態不接受此回答」。

## 根因

`crates/thala-domain/src/decision.rs` 的 `decision_for_answer` 把 `(ApproveGateChange, Approve)` 歸入 `AnswerError::Unsupported`，沒有對應的 decision 可寫。

## 做法（不改 schema）

沿用既有種類 `DecisionKind::BlockedResolved`，比照 sizing（`sizing:{plan}@{revision}:{digest}`）的先例，
`reason_resolved` 放綁定字串。理由：`decisions.kind` 有固定 CHECK 白名單，SQLite 不能就地修改；
新增種類須新增 migration 0007 並改動寫死 schema 版本的 release fixture，超出本張範圍。
本張沒有修改 `crates/thala-store/migrations/` 與 `docs/m5-spec.md`，schema 版本不變。

綁定字串由 `thala_domain::gate::gate_change_resolution` 產生（第二部分重用）：

```
gate-change:{claim}/spec@{spec 版本}/candidate:{source candidate}/gate:{gate id}@{pin identity}
```

pin identity 為該 gate 在 plan 中的 `GatePin::identity()`。claim、spec 版本、candidate、gate、pin revision 任一不同，字串就不同。

## 行為

- Approve：gate 已在 plan pin 且 candidate 存在時，產生 `BlockedResolved`；無法解出綁定時仍為 `Unsupported`。
- 已有相同綁定的核准時，重送同一回答回 `AnswerNotApplicable`，不新增 decision。
- Reject：行為不變。

## 限制

在第二部分（核准後讓 claim 繼續前進的推導）完成之前，核准只會被記錄，claim 仍停在同一個問題。
