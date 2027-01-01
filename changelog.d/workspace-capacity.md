### Fixed

- 多張 claim 同時進行時，不再因為保留中的 worktree 數達到授權的並行數就停止派工。派工前的檢查改用設定的 `worktree_capacity`，授權的並行數只限制執行中的 job。
