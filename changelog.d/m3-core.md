### Added

- M3 Bootstrap Execution 已合併工作包 WP0～WP9、WP11、WP12a（`feature/m3-core`，尚未出關）：新增 `thala-daemon`，包含 daemon 啟動序列與單例鎖、`runtime.lock`（runtime_root 單 daemon 獨佔）、runtime instance 閘門、job envelope 五檔與 wrapper、Linux process group 與 Windows Job Object 第一備援、受信任 gate runner（#1302）、launch／rediscover／cancel、skill 掃描與 job HOME materialization、Codex／Claude 命令表與 discovery（agy 只 discover、不派工）、monitor 查詢（Unix socket／Named Pipe）、worktree 建立與登記。
- `thala-store` 新增 migration 0004（M3 additive 表與 trigger、寫入者分工、facts 載入）；`thala-git` 新增 worktree、refs 與 `commit_is_ancestor`、`resync_preview`、`update_ref_cas` 等 adapter 方法；`thala-domain` 新增 agent 型別與 M3 純函式（rediscover、pending Ready、stage 派工禁止、skill pinning）。
- 尚未合併：Core 迴圈與收取（WP10）、worktree 清理（WP12b）、CLI 與 doctor（WP13）【待填：合併後】。M3 出關條件尚未全數完成（E4 與 E8 未完成，見 `docs/m3-exit-report.md`）。
