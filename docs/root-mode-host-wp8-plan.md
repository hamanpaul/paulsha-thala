# Root-mode 主機與容器測試分工

## 根因與證據

`crates/thala-daemon/tests/uid.rs` 的 `m4_wp8` 測試使用 container 部署；`crates/thala-daemon/src/wrapper.rs` 的 `configure_cargo_vendor` 要求 image 契約目錄 `/opt/thala/cargo-vendor` 存在。CI runs 47292011872、47314407839、47333353786 的主機 runner 缺少該目錄，回報「container Cargo vendor 目錄不存在或不可讀」，導致 job 未產生 terminal.json；12 個容器測試失敗，其餘 23 個通過。

主機 root-mode 步驟執行 uid 中其餘 ignored 測試及其他既有 root-mode 測試；container 工作的 image 由 `docker/tests/wp8.sh` 列舉並執行全部 ignored `m4_wp8::` 測試，並核對結果數量。

主機的 uid 列舉與執行都使用 `--ignored --skip m4_wp8::`，並以列舉結果核對執行數；容器則以 `m4_wp8:: --ignored` 列舉及執行，核對全部結果。既有其他測試的篩選條件維持不變。

## Tasks

- 為每條 machine gate 驗收新增持久的自動化測試，包括主機與容器篩選、計數及負例。
- 主機列舉及執行 uid 時使用一致的容器測試排除條件，保留計數比對。
- 驗證 workflow 語法與相關測試，維持 policy 版本和 pin。
