### Fixed
- Core 的等待收集判斷（`derive_core_step_with_gate`）改為適用所有 persona：同一 stage 的 current job 處於 `Launched` 或 `Terminal { collected: false }` 時，不再建立新的 attempt，改為等待結果收集後再依實際結果推導下一步。先前只限 planner 與 plan review，build／review 會在前一個 attempt 結果收集前重複派工（#111）。
