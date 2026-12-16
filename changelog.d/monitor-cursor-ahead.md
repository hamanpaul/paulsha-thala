修正 monitor 遇到超過資料庫通知序號高水位的 cursor 時回報 CursorExpired，讓 consumer 重新查詢狀態。
