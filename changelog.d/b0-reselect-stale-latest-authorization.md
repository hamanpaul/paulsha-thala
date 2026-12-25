### Fixed

- 有啟用策略時，沒有後繼的重選（`reselect_ready_job`）也會核對準備時的策略與授權序號；Core 載入 facts 後策略或授權再次變更時，該輪放棄並於下一輪以新 facts 重新推導，不再釋放預留，也不再記錄由未推導過的策略產生的 `selection_waiting`。
- 授權修訂後，下列五處改依最新版本判定：必要 skill 的模型過濾、訂閱並行上限的模型名單、子 claim doctor 告警、planner 骨架與 prompt 的 git 操作與風險審查設定，以及 facts 載入時的 workspace 容量與受阻詢問期限。
