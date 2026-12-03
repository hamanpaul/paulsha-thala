# 修正 forge 新鮮度健康判定

forge refresh 執行成功或失敗時都會寫入 `ForgeRefresh` 新鮮度紀錄。設定 forge 但尚無刷新紀錄時，health 不會因 daemon 啟動三個週期而逾期；已有紀錄且最後成功時間過期時仍會回報逾期。
