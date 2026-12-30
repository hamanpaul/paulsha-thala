### Added

- 同 UID 直接部署的單一 Core 能依 claim 讀取各 repo 的目標分支、gate 與 forge，在各自的 Git checkout 派工、收取、合併及清理。清理時讀不到單張 claim 的資料會略過該張，其餘 repo 仍可採納 plan。狀態、決策佇列和診斷會標示 repo。
