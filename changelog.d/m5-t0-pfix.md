### Fixed

- 依 R30／R31 修正並行 claim 的 worktree 收取判定：同 repo 且退出觀測前已登記、觀測後才標刪除的路徑，即使尚未實體清理也採認；未登記、他 repo、觀測後登記與 launch 前已刪除的歷史重建仍判 BranchMutation。
- 新增具名時序回歸測試，並精確登記 R31 授權的單一 M4 測試差異；F-CHD12 基準維持 e5a90d9。
