### Added

- M3 Bootstrap Execution 已合併工作包 WP0～WP9、WP11、WP12a（`feature/m3-core`，尚未出關）：新增 `thala-daemon`，包含 daemon 啟動序列與單例鎖、`runtime.lock`（runtime_root 單 daemon 獨佔）、runtime instance 閘門、job envelope 五檔與 wrapper、Linux process group 與 Windows Job Object 第一備援、受信任 gate runner（#1302）、launch／rediscover／cancel、skill 掃描與 job HOME materialization、Codex／Claude 命令表與 discovery（agy 只 discover、不派工）、monitor 查詢（Unix socket／Named Pipe）、worktree 建立與登記。
- `thala-store` 新增 migration 0004（M3 additive 表與 trigger、寫入者分工、facts 載入）；`thala-git` 新增 worktree、refs 與 `commit_is_ancestor`、`resync_preview`、`update_ref_cas` 等 adapter 方法；`thala-domain` 新增 agent 型別與 M3 純函式（rediscover、pending Ready、stage 派工禁止、skill pinning）。
- 尚未合併：Core 迴圈與收取（WP10）、worktree 清理（WP12b）、CLI 與 doctor（WP13）【待填：合併後】。M3 出關條件尚未全數完成（E4 與 E8 未完成，見 `docs/m3-exit-report.md`）。
- C5 身分來源：codex 的 observed model 改取 harness 寫入的 rollout 檔（經 stdout 的 `thread.started.thread_id` 連結），claude 改用 `stream-json` 的 `assistant` 事件；payload 自報 model 忽略（待 owner 覆核）。
- Prompt 經 stdin 交付（codex 以 `-`、claude 無 prompt 參數）；`dispatch_enabled` 的命令表不得含 `{prompt}`。
- `within_allowed_scope` 在 M3 恆為 true；範圍保證來自收取時檢查、gate 與 reviewer stage。
- Builder-first 推導：SatisfyUntilDone 或 CrossValidation、無 candidate 且有 Missing 驗收標準時，builder 為產出者；`CandidateNotRetained` 計為 builder 的一次失敗，每個 job 至多計一次 retry。
- Store 寫入遇 busy 採無進度期限（連續 120 秒無任何提交才回 BUSY，總上限 600 秒）；實作於 WP10 合併後生效。
- root 執行但 git 布局不合格時退回同 UID 模式，doctor 寫 `UidSeparationUnavailable`（未指出具體原因）。
- 原子寫入暫存檔命名為 `<name>.<pid>.<seq>.tmp`；crash 留下的暫存檔不自動清除、不被讀取。
- 候選輸入的 worktree 以 candidate live ref 解析出的 commit checkout；解析失敗計入三次上限。
- 已收取但無退出列的 launched job，由 daemon 補寫 `tree_exited`（同 instance）或 `runtime_instance_changed`（跨 epoch）。
- worktree add 與候選解析的三次上限為 process 全域計數，daemon 重啟才重置。
- `git_operations.ship_candidate_id` pending 期間為 NULL，ID 由 immutable 請求欄位決定性重建（M3 已知限制）。
- 無 sidecar 的 legacy pending git 操作寬限自首次觀察起算；寬限為 Core 固定 120 秒，無設定欄位。
- worktree 刪除條件 (4) 的參照掃描排除已收取 job 的輸入（`m3-wp12b-r9-rulings` (a)）。
