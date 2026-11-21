### Fixed

- M5 出關 R101-B（F8）：builder 前次 attempt 以 harvest 層 `branch_mutation` 失敗（例如依 review 意見 `git reset --hard` 改寫歷史）時，重試 prompt 只帶更早 attempt 的 review findings，與上一次逐 byte 相同，builder 確定性重複同一動作直到 RetryExhausted。現在 builder prompt 新增 `# BuilderHarvestFailure` 段（最新一次已收取的 builder attempt 為 `branch_mutation` 且無 candidate 時），寫明 attempt 編號、failure_class 與「已交付歷史不得 reset／rebase／amend／squash／force，移除 commit 須用 `git revert <sha>`」提示；`# SemanticRepair` 也附同一提示。P7 的 candidate 綁定選取規則不變。
