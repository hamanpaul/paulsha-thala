新增 reselect_ready_job：預留後策略或授權改變的 Ready job，在同一個交易內釋放舊預留並派出後繼（或只釋放並記錄 SelectionWaiting），重送冪等；Core 對帳改走此入口，begin_launch 系列在策略或授權已變動時拒絕取得啟動資格。
