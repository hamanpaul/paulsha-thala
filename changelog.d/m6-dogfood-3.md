### Added

- 兩個唯讀 CLI：`thala decision-queue` 與 `thala next-step --claim <CLAIM>`，輸出既有 monitor view 的 JSON；經 `thala-ctl exec` 呼叫時屬唯讀命令（issue 62 的一部分）。
- monitor 的下一步 view 新增結構化的 `blocked_reasons` 與 `waiting_conditions`（值來自 Core 同一次推導，沒有時省略）。monitor 協定版本由 2 提高為 3，舊版本的請求會收到 ProtocolMismatch；release 的 monitor_wire 同步提高為 3，舊 daemon 不能熱切換到新 release（issue 63 的第一部分）。

### Changed

- ship candidate 的 integration gate 啟用 `thala-daemon/test-support` 測試（gate revision 2→3）；root-mode 與 Windows 測試仍由 GitHub CI 補驗。
- CI：主機的 root-mode uid tests 步驟排除容器契約測試（`m4_wp8::`），這批測試由 container 工作在 image 內完整執行並核對數量。
- planner 的 plan 標記規模過大（sizing_not_green）而授權沒有子 claim 的拆分額度時，先詢問主 agent：自行拆分並撤回，或回答 approve 繼續原 plan；不再直接派出 plan review 與 build（issue 82 的第一部分）。

### Fixed

- Core 讀取 facts 後、取代 Ready job 之前，該 job 已被啟動時，reconcile 不再因「只接受 Ready job」而失敗；改由下一輪重新推導，不重複派工。
- agy 的額度用盡（Individual quota reached）判為週額度用盡並改派其他模型；單獨的 RESOURCE_EXHAUSTED 判為限流並等待。
- claim 以 Done 結案後，寫入父子 claim 的終局 view；已結案的 view 不再因全域序號前進而顯示過期。
- 外連擷取的 stop 路徑：主流程與訊號處理對同一個子行程重複等待，CPU 吃緊時會把已排空的擷取誤記為「capture drain unproven」；改為由子行程自行記錄結束狀態，無法證明排空時仍視為未完成。

（以上由 Thala 在 v0.0.1 正式環境中並行完成。）
