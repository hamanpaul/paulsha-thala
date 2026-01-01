### Fixed
- `thala-daemon` CLI 的 `--file` / `--answer` 共用讀取路徑先檢查解析後目標是否為一般檔、是否超過 4 MiB 上限，拒絕 FIFO、字元裝置與 symlink 指向的非一般檔，並保持原有 `輸入檔案過大或不是一般檔`、`輸入檔案無法讀取`、`輸入 JSON 格式錯誤` 識別；有效 JSON 一般檔與 symlink 仍可成功提交。
