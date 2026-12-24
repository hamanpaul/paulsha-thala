### Fixed
- 退回後的修復沿用產生 candidate 的模型：單元 gate、審查、整合 gate 失敗，或衝突解法被審查退回時，被退回的是 candidate，產生它的 job 本身已完成，所以原因被當成 Initial，選模沒有任何限制；有、沒有啟用策略都會換成授權在前或剩餘額度較多的另一個模型。現在 producer 把原因標為指向原 job 的 SemanticRepair（整合 gate 仍是 IntegrationRepair），原模型能用就沿用。
- 原模型不能用（未授權、owner 停用、tier 或策略不允許、adapter 不支援、停派、pi 沒有 API 授權或預算、週額度過低或用盡、低於預留下限、到守門線、5 小時用盡、登入失效或 CLI 不存在）時改派，記為 Reassign 並排除原模型，每日彙整才會計入；原模型滿格或限流不算，照既有等待。改派後已預留的 job 在原模型恢復後仍沿用；它自己變成不能用，或策略、授權在預留後改變時才重選。
- Core 在原模型的 provider 冷卻時等待（Waiting），不再把它當成 5 小時用盡而改派；冷卻結束後仍派原模型。`reassign_excluded_model` 只在最近一次失敗是 Reassign 時才回模型，改派的 job 逾時後不再排除錯的模型。
