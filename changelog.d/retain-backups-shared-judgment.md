### Fixed
- release 的 retain_backups 改與 retention 共用同一個備份保留判定，且只刪檔名出現在 promotion 紀錄 backup_path 的備份；操作者放在 backups 目錄的其他檔案、symlink 與無紀錄的 sqlite 檔不再被刪除（#11）。
