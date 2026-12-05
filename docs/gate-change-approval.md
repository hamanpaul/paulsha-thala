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

## 第二部分：核准後推導繼續前進

兩個判定位置都經由同一個函式 `gate_implementation_diagnostic`（`crates/thala-domain/src/next_step.rs`）讀核准，
它在自我修改成立後呼叫 `gate_change_approved`：以 plan 中該 gate 目前的 pin identity、claim、spec 版本、source candidate
重新計算 `gate_change_resolution`，與 `BlockedResolved.reason_resolved` 逐字比對（比照 `sizing_needs_answer`）。相符就不回診斷。

1. `gate_change_needs_approval`：靠該診斷判斷是否詢問，核准相符時不再產生 `ApproveGateChange`。
2. 驗收判定：靠該診斷決定證據是否被採信（C4），核准相符時該 gate 既有的已接受證據判為有效，claim 往後續階段推進。

兩處共用同一判斷，所以「不再詢問」與「證據有效」同步成立，不會只放行一邊。
核准只針對單一 gate；candidate 動到兩個 gate 的實作路徑、只核准其中一個時，另一個照舊詢問。

未核准的自我修改不會因此通過：沒有相符綁定時診斷照舊產生，證據不被採信、仍詢問；
spec 版本、candidate、gate、pin identity 任一不同即不相符。Reject 行為不變。
gate 變更的核准不取代最終核准：`FinalApproval` 的流程沒有改動，合併仍須最終核准。

### lineage 重用證據時的核准對象

證據若是從 lineage 祖先重用（`LINEAGE_REUSE`），自我修改檢查仍看證據原本的 subject，
但核准查詢一律使用「目前驗收／詢問所綁定的 subject 的 source candidate」
（`gate_implementation_diagnostic_for` 的 `approval_subject`）。因此祖先的核准不會放行子 candidate，
子 candidate 自己的核准則能解除子的詢問。
