### Added

- 以功能為主的架構文件（`docs/architecture/`）：一張架構總覽（每個節點寫「功能＋一句作用說明」）與 11 個功能頁（工作受理、規劃與下一步決策、agent 選擇與派工、job 執行與隔離、審查與 gates、合併與出貨、owner 介入、量測與試跑（評測選用）、容器營運、狀態與稽核、外部整合），由 architecture-fact-layer skill 與 Archify 3.2.0 產生，事實釘在 RC `7d6012ba`（尚未合入 main）。附重建與檢查工具 `tools/architecture_*.py`、文件檢查測試 `tests/test_architecture_docs.py`，CI 新增 `python` job（先抓取釘選 revision 再執行 `tests/` 的 pytest，滿足 R-19）。
