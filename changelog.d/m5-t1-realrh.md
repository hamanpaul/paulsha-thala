### Fixed

- 修正真 planner 缺 Plan 契約與系統 digest 的 `plan_parse_failed`；以 claim facts 預填骨架，明列 gate／skill／review／ship 驗證條件。
- 補齊 builder／reviewer（含 selector／comparison／integrator）payload 與工作目錄資源說明；不改 schema、migration 或驗證規則，適用 §5.7(e) 熱切換（R37）。
- 依 R38 僅為容器內 UID 分離的 Claude job 啟用非互動工具權限；保留 host／Windows、出貨表與既有 OS 隔離，補逐 job 回歸及真 UID 隔離探測。
