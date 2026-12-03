# 關閉自動 gc 的計畫

根因與證據：`crates/thala-git/src/git_env.rs:55` 的統一執行層隔離設定但未指定 gc 或 maintenance；`docs/m4-spec.md:2499` 只要求 job HOME 的 gc 設定。自動 gc 在 pack 累積後可能寫入 `objects/info/packs`，而共用 store 啟動檢查不會放寬寫入位元（`docs/m5-exit-report.md` 第 5 節）。job 的 `GIT_OBJECT_DIRECTORY` 指向私有物件目錄，alternates 指向共用 store；自動維護針對主要 object directory，而不是 alternate，共用 store 不會因 job 的自動 gc 被直接維護，但 job HOME 仍有 gc.auto=0。

呼叫盤點：`crates/thala-git/src/cli.rs` 與 `object_import.rs` 經 `isolated_git_command` 執行所有 Git 操作，包括 worktree、refs、commit、fetch、物件匯入與明確的 gc-readback；統一注入兩個設定，明確 gc 仍可執行。`fixture.rs` 同樣使用該層，僅供測試。`rg 'Command::new\("git"\)' crates` 找到的其他位置位於測試模組、測試檔、測試用 fake harness 或 testkit；沒有其他直接寫入受管 repo 的產品呼叫。`layout.rs:891` 已自行帶兩項設定，該處為測試。

任務：
- [ ] 為每條 machine gate 驗收新增持久的自動化測試：以超過門檻的 pack 驗證執行層與對照組，並驗證兩項設定。
- [ ] 統一執行層注入設定，補充 M4 規範與變更片段。
- [ ] 執行相關測試與要求的本機檢查。
