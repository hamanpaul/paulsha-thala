### Fixed
- 受管的同 UID 直接部署執行 CargoTest gate 時，與容器部署一樣回收由 wrapper 收養的孤兒程序；先前以 `/proc/<pid>` 判斷程序結束的 4 項測試必定失敗，integration gate 無法通過。
