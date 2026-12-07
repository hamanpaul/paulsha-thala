
### Fixed
- release 的 retain_backups 與 retention 的備份判定走訪位置一致：判定選中但沒有 promotion 紀錄的檔不刪，卻仍算已處理，不再多刪較新的有紀錄備份；prune_backups 的閉包改回報已刪、不刪、失敗三種結果。
