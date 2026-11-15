### Fixed

- 修正非空 gate scope 導致 cohort report JSON 無法以既有 `CohortReportView` 解析的相容性退化；JSON 不新增欄位，scope 保留於 inspect、文字附錄與定稿 report.md，新增真 store／CLI regression。
- 修正真 planner 缺 Plan 契約與系統 digest 的 `plan_parse_failed`；以 claim facts 預填骨架，明列 gate／skill／review／ship 驗證條件。
- 補齊 builder／reviewer（含 selector／comparison／integrator）payload 與工作目錄資源說明；不改 schema、migration 或驗證規則，適用 §5.7(e) 熱切換（R37）。
- 依 R38 僅為容器內 UID 分離的 Claude job 啟用非互動工具權限；保留 host／Windows、出貨表與既有 OS 隔離，補逐 job 回歸及真 UID 隔離探測。
- 明確說明規劃風險的 privileged/irreversible 語意，避免將正常受控且可回復的 git 收尾僅因列入清單而誤判；高風險 Plan 仍需真 review。
- 預填候選 ref／ship candidate 必要 git 操作並明列依賴，修正 builder candidate 採納後 gate／review 因缺 live ref 而無法啟動；不繞過授權或 checkout 驗證。
- 依 R39／R39-a 隔離 Container CargoTest 測試的 Git object 環境、關閉 incremental／debuginfo；unit gate 以 candidate/base diff 選擇變更 package，保守退回 workspace 並持久記錄 scope；integration 維持全 workspace，無 schema／migration 或 M1～M4 測試期望變更。
- 修正 changed-crates base 的交付鍵，保留 wrapper 對 THALA_* 的防線，新增完整 wrapper 啟動與 scope payload 保存的先紅後綠 regression。
- 補齊 gate scope 從 terminal 到 store／inspect 的 daemon 收取接線；保留既有 domain 轉換及 exit-based gate 判準，真 Core regression 證明 nonzero 仍為 Fail，無 schema／migration 變更。
- 依 owner R40～R43 修正 Container CargoTest 活躍期間的 adopted zombie 回收，保留主程式狀態與驗證；layout 測試 helper 改 euid／egid 並登記精確差異；三種 image 補 rsync／system node，integration revision 2 加 --no-fail-fast。無 schema／migration，既有測試斷言不變。
- 修正真 gate 的 /claim TMPDIR 暴露的 M5 T0 fixture 與 UID root-suite mock 暫存路徑問題；保留產品資料 mount 守衛及原 M4 測試／全部斷言，新增先紅後綠 regression，並將實際 /claim mount 納入零模型完整掃描。
