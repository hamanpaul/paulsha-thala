新增 `thala scheduling deactivate`：策略啟用後可停用並回到沒有策略的行為，不必還原資料庫備份。新增狀態序號（啟用與停用事件中最大的序號），`show` 輸出 `state_seq`；`apply` 的預期序號改與狀態序號比較。並更正 `docs/scheduling-policy.md` 新增模型步驟 4 的授權修訂說明。
