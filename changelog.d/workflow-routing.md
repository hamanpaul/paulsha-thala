### Added

- 送件時依任務類型選用工作流程。在送件檔填 `task_class` 即可，改用別種流程須附 `workflow_reason`，理由會保存並列入 `workflow stats`。`--dry-run` 顯示選用依據、至少需要的 job 數與 budget。使用一般流程的既有送件檔與授權範本不需修改。
