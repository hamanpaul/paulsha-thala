### 新增
- 可以用 `thala submit --revise-authorization` 加上暫時授權（帶 `expiry`）；到期後 Core 自動還原。新送件不可帶到期條件；store 寫入前檢查還原目標、`with_parent` 與期限，不符以退出碼 3 拒絕。新增還原前後的 Core 切點與對應測試，說明見 `docs/scheduling-policy.md` 的「暫時授權」。
