### Fixed
- `thala-ctl m5 pair-run` 改以逐欄 key=value 解析 `trial freeze status`：必要欄位須齊全、不重複、格式正確（64hex、非空分支、數字時刻），並接受行尾的 `rc_subset_fixtures=`（6009052a 起產品輸出），未知欄位仍 fail-closed；修正 X7 對照臂在任何 active 凍結下回報「凍結狀態格式不符」。regression 的狀態行改為產品實際格式並加防漂移檢查。
