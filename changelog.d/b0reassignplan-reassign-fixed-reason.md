### 修正：原因固定的 stage 失敗後的選模與 Capacity 改派（WP-b0reassignplan）

- 原本：planner（Initial）、整合修復、衝突解決、衝突審查，以及 plan 審查退回後的 planner，原因固定，選模不看最新失敗，所以 ModelUnavailable 時一直派同一個模型直到 RetryExhausted，語意失敗後也不保證沿用原模型；`Capacity` 對應到等待，不計重試，stderr 出現 capacity unavailable（claude、codex、agy）或 overloaded_error（pi）時會無上限地再派同一個模型。
- 現在：選模改用 `model_selection_reason`，依最新 attempt 的失敗為 Reassign 或 SemanticRepair 選模（producer 的 reason 與輸入不變）；`reassign_excluded_model` 在沒有其他授權模型能接該 stage 時不排除失敗的模型；`FailureClass::Capacity` 改為 Reassign，計入重試上限，pi 的 overloaded_error 也會改派；其他訂閱都滿格時由既有的容量判斷等待。
