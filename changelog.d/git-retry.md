### Fixed

- Git 查詢暫時失敗時，Core 保留已核准的 plan 及預留中的 gate，恢復後沿用原有 attempt。確認 gate 來源 commit 或目標分支不存在時仍會重新規劃。
