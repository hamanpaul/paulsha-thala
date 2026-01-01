# Plan sizing 與拆分

planner 的 plan 標記 `sizing_not_green`，且目前授權沒有 `child_claim_allowance` 時，下一步提出 `split_plan` 問題，顯示「plan 的 sizing_not_green 且未授權拆分子 claim；請主 agent 拆分並撤回此 claim，或回答 approve 繼續原 plan（仍須通過適用的 plan review）」。此時不派 plan reviewer 或 builder，也不採納該 plan。

主 agent 可自行拆分並透過既有 `thala cancel` 撤回原 claim；回答 `approve` 表示同意繼續原 plan，後續仍依原有風險規則執行 plan review。回答只適用於該 plan 內容；新版 plan 須重新判斷。沒有標記 `sizing_not_green` 的 plan 維持原有行為。
