# 拒絕最終核准時結案

主 agent 透過 `thala decide` 拒絕最終核准時，Core 先核對本輪下一步中仍有同一個 ship candidate 的 `FinalApproval` 問題。題目已失效時，回答記作 `question_not_open`，claim 維持原狀。

回答有效時，Core 在同一筆 SQLite 交易中寫入拒絕決策、標記回答為 `applied`，並以 `Closure::Reject` 結案。結案理由來自回答，`decided_by` 指向該決策。沿用既有結案流程釋放 merge queue、處理尚未完成的 job、套用 candidate ref 保留期，其他待處理回答記為 `claim_closed`。交易失敗時上述寫入一起回滾。下一張 claim 可在原目標分支繼續。

這次修正限於最終核准，維持 `approve` 與其他問題的既有行為。M3 規格 §10.7.3 對其他問題的拒絕也記載結案，現行實作只記錄決策，差異待另案確認。既有歷史拒絕決策缺少題目身分，不據此追溯結案。

回歸測試 `m7_final_reject_closes_head_and_advances_queue` 以暫存 Git repo、SQLite 及兩張 claim 驗證決策與結案相連、下一張可接續核准，並確認目標分支未移動。
