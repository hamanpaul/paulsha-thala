### 變更
- 新增純函式 `concurrency_slots`，依剩餘額度與額度到期時間比對 `concurrency_rules`（第一個符合者生效，未知值沿用固定值）；`SelectionReasonKind` 新增五個容量類原因。本變更尚無呼叫端，選模與派工行為不變。
