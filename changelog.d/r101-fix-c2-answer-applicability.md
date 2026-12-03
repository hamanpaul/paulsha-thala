### Fixed
- R101-C2（F9 後續）：`decision_for_answer` 對 `ResolveBlocked(RetryExhausted | AdversarialReviewExhausted)` 的 Approve 回傳 `AnswerNotApplicable`。升級前已排入或舊 view 送出的 answer request 以既有的 `answer_not_applicable` outcome 結清，不再寫入 `BlockedResolved` decision；`thala decide` 對這兩種問題回「目前狀態不接受此回答」（退出碼 3）。推導與 `NextStep` 不變，其他 BlockedReason 行為不變。
