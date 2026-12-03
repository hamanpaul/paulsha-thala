# 修正 forge 新鮮度健康判定

設定 forge 時，health 不再因缺少 `ForgeRefresh` 新鮮度紀錄而在 daemon 啟動三個週期後回報逾期；已有且過期的 forge 新鮮度紀錄仍會被判定逾期。
