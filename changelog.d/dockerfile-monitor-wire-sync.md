### 修正

- docker/Dockerfile 內嵌的 builtin release 腳本 `monitor_wire` 改為 3，與 `MONITOR_WIRE` 一致（issue #104），正式 image 得以建置。
- `m5_dockerfile_lint` 的假 Core 改由 `DAEMON_PROTOCOL`／`MONITOR_WIRE` 產生，並新增腳本字面值與 Rust 常數的同步斷言；`wp4a2-regressions.py` 的假 Core 同步為 3。

- 修正 `release_seed` 單元測試 `s17c_2_...` 的假 Core 自報 `monitor_wire` 由 2 改為 3，與 Dockerfile 腳本及 `MONITOR_WIRE` 一致；同步更新 F-CHD12 該筆條目的 `after_tokens`。
