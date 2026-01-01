## 新增

- `ApproveGateChange` 回答 Approve 現在會被接受，以既有的 `BlockedResolved` 持久化成帶綁定（claim、spec 版本、source candidate、gate id 與 pin identity）的核准；重送同一回答不重複寫入，Reject 不變。不改 migration 與 schema。
