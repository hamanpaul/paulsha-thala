### Fixed

- 修正 JEV Answer 與非同步 proxy 事件寫入的競態：有本機連線位址的 Answer 最多等待 2 秒，每 10 ms 重查並只綁定唯一放行事件；事件缺失或不唯一仍記為 malformed_reply，並透過既有 doctor 說明配對失敗。拒絕事件仍記為 proxy_refused，其他 outcome 的等待規則不變。
