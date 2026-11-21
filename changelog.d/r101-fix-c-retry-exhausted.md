### Fixed

- M5 出關 R101-C（F9）：`Blocked(RetryExhausted)` 與 `Blocked(AdversarialReviewExhausted)`（輪數只增不減，出口是調整 `adversarial_review_limit`）不再向主 agent 提出可 Approve 的 `ResolveBlocked` 問題。重試數只增不減、推導不讀 `BlockedResolved`，回答 Approve 只會多一筆介入、同一個問題再出現。投影（`derived_view_for` 的 `questions` 與渲染文字）改為省略該問題並顯示下一步：可撤回（`thala cancel`），或由 owner 以 `thala submit --revise-authorization` 調整授權的 `retry_limit` 後重新評估。推導、`NextStep` 動作、其他 BlockedReason 的問題行為不變；不改 schema、migration、protocol、wire，不新增 enum 值。
