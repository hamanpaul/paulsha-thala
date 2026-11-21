### Fixed

- test(gates): `scripts/gates.sh` 新增 `python` gate，執行 `scripts/tests` 的 P13 regression 與未由 cargo test 涵蓋的 `docker/tests/*_regressions.py`（no-docker、隔離 HOME）；修正 `p13_batch2` 的 image 回滾測試改為容器運作中情境，對齊 fix-B2H「停機且無持久維護 Drain 時拒絕回滾」語意（R101-E／F10）。
