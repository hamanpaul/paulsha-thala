### Changed

- M5 出關後續：CI 的 linux 工作釘在 ubuntu-24.04（與產品映像檔同版；ubuntu-latest 已是 26.04，其 curl 8.18.0 在 proxy CONNECT 被中止時不回報本機位址，F-JPX2 必然失敗）；`docs/m5-exit-report.md` 記錄 2026-12-03 併入 `main`、合併時的 CI 狀態與 owner 裁決，並補上交給 M6 的項目。

### Fixed

- 修正啟動時的共用 object 檢查：略過 git 進行中的鎖檔（Core 擁有、檔名以 `.lock` 結尾、權限不超出 0644 的一般檔案，例如自動維護的 `objects/maintenance.lock`），其餘不合規的節點照舊拒絕。原本 daemon 若在 Core 執行 git 時重啟，有很低的機率因這個鎖檔而啟動失敗一次；在 git 2.47 以上（自動維護改為背景執行）較容易發生。
- 測試：`r105_f8_commit_under_shared_repository_0640_passes_startup_layout` 的 git 呼叫關閉自動維護與自動 gc。git 2.47 起自動維護在背景執行，commit 返回後鎖檔還會存在一小段時間，測試走訪 objects 的輔助函式會撞到（以 git 2.56.1 實測 30 次失敗 2 次，修正後 60 次全過）。
