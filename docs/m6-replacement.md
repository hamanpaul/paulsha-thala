# M6 cortex 取代：固定盤點與清單契約（D1-1）

依據：`docs/m6-design/wp-d1-cortex-replacement.md` §5.1、§4.5、§5.7；規格 `docs/m6-spec.md`（r17、§11）。
實作：`crates/thala-daemon/src/installer/cortex_inventory.rs`。本模組只定義格式與驗證，不做 I/O、不刪除任何東西。

## 清單格式（schema_version = 1）

`InventoryDocument { schema_version, entries, findings }`。每個 entry 的欄位：
`path`、`kind`（file／directory／symlink／entrypoint／git_ref／worktree）、`ownership_evidence`、
`users`（每個使用者須有 `evidence`）、`expected_identity`、`git_item`、`delete_preconditions`、
`removal_step`、`absence_check`；symlink 另有 `symlink`（連結身分與目標）；directory 另有 `children`
（經審查的子項目清冊）；entrypoint 另有 `entrypoint`（`block_method`、`applicable_identities`、`verify_method`）。
不建 fence（owner 2026-12-05 裁決），入口停用以這三欄記錄。

## 入列規則（`validate_entry`／`build_executable`）

- 缺歸屬證據、沒有使用者、或任一使用者缺處置證據：拒絕。
- 路徑為 §5.7 的共用父目錄（含結尾斜線）或含 glob 字元、目錄項目沒有已展開的子項目清冊：拒絕。
- entrypoint 缺三欄位之一、symlink 缺身分或目標、git_ref／worktree 缺 `git_item`：拒絕。
- 未知路徑、未知 schema、不可讀 authority 以 `findings` 表示，存在任一則整份清單被阻擋，不能省略；`schema_version` 不符亦拒絕。
- 任何被拒項目使整份失敗，不靜默略過。
- `pending_dependency`（例如 watcher 改接 Thala 尚未完成）只讓該項列入「暫緩」，不阻擋無相依項目入列，也不宣稱相依已解除。

清單內容固定，不接受執行時 glob；digest 綁定與 journal 屬後續 claim（D1-6）。
