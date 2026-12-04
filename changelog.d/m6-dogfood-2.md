### Changed

- CI（GitHub Actions 計費，owner 12-04）：`Tests` 的 feature 分支只由 pull_request 觸發，push 只留給 main，同一次推送不再跑兩份；Windows job 只在 main 或 PR 帶 `ci:windows` label 時執行（PR 中途加 label 會只補跑 Windows）；linux 工作在 test-support 失敗後只繼續 root-mode 與兩個 cargo tree 檢查，crash points 的 release 建置、mingw 下載與 Windows 交叉檢查只在前面全部成功時執行；mingw 下載移到 Windows 交叉檢查前。`scripts/tests/check_linux_test_workflow.py` 改為檢查新的條件。
- preflight 新增 `tests-test-support`（`cargo test -p thala-daemon --features test-support --no-fail-fast`），本機推送前就會執行 CI linux 的 test-support 測試；root-mode 與 Windows 仍只在 CI 執行。

### Fixed

- planner 的 plan 有格式錯誤（例如 tasks[] 缺 done、未知欄位、型別錯誤）時，在收取當下判為輸出無效並在授權的重試上限內重新規劃，claim 不再永久停在「plan 採納失敗」；重試用盡時訊息標明是 planner 輸出無效。升級前已因此受阻的 claim 以取消後重送處理（issue 80 第二部分的前半）。
- CI：root-mode uid tests 步驟從同一次建置取出 `thala-isolation-probe`，安裝到 `/opt/thala/bin/thala-isolation-probe`（root:root 0555），對應產品寫死的探針路徑；先前在 GitHub runner 上因找不到探針而失敗。產品程式與容器內路徑不變；新增 `ci_root_probe_workflow` 測試固定 workflow 的取檔與安裝順序。

（由 Thala 在 v0.0.1 正式環境中自行完成：issue #85 由 agy 擔任 builder、全程零介入。）
