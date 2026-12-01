### Fixed

- `thala-ctl restore-backup` 的結論與提示改寫到 stdout，首行保留具體原因：非法備份檔名為 `FAILED`（退出碼 2）、容器仍在執行與缺少 `THALA_IMAGE` 為 `REFUSED`（退出碼 3）、還原失敗為 `FAILED` 並附 docker run 退出碼（退出碼 4），不再只顯示通用結論；docker run 內層輸出仍由入口縮排。
