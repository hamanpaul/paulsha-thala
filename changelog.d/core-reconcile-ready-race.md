修正 Core 讀取 facts 後 job 已啟動時，reconcile 因過期的 Ready 狀態失敗；改由下一輪重新推導，避免重複派工。
