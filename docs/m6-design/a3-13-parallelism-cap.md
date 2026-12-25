# A3-13(a) 合作式併行上限（實作說明）

依據：`wp-a0-direct-deploy.md` §5.4(a)、§12；owner 2026-12-05 裁決數字 8（#32）。

## 實作

- `gate_runner::container_cargo_pairs` 兩種部署都回傳 `CARGO_BUILD_JOBS=8`、`RUST_TEST_THREADS=8`；UID 隔離（Container，或持有租約的 Local，即 `wrapper::uses_attempt_object_context` 為真）另加 incremental 與 debug 三個鍵（值 0；owner 2026-12-16 裁決），Local 同 UID 與 Windows Local 不加。wrapper 的 `job_environment_values` 最後才合併這組值，`launch.env` 蓋不掉。
- CargoTest gate：`split_cargo_test_args` 將 `-j`／`--jobs`、`--test-threads` 超過 8 於驗證時拒絕；執行前 `with_parallelism_defaults` 在缺少時補 8，顯式 1～8 保留。gate 子程序同樣套用上述環境。
- 設計寫「待查」處以程式為準：設計引用的行號已因後續修改位移，以函式名稱為準。

## 保證

- 實際 job 收到固定為 8 的環境值；可信 CargoTest gate 的併行參數不超過 8。
- 未覆寫時，Cargo 編譯工作與 libtest 測試工作各最多 8。

## 不保證

- agent 刻意以參數或子命令環境覆寫後仍為 8（不攔截，由送件限制與審查約束）。
- 同一 job 並行啟動多個命令、rustc 內部執行緒、其他工具或跨 job 總負載不超過 8 核。
- 時序測試從此不再失敗。

## 持久測試

- `wrapper.rs`：`m5_exit_p12_container_agent_environment_is_whitelist_plus_cargo_settings`、`m5_exit_p12_local_agent_environment_by_isolation`（兩部署皆為 8，`launch.env` 無法覆寫）。
- `tests/trust.rs`：`a3_13_cargo_test_parallelism_cap_defaults_keeps_and_rejects`。
