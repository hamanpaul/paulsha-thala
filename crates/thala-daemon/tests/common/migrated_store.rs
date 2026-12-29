use std::fs;
use std::io::Write;
use std::path::Path;
use thala_store::connection::{open_path, StoreConnectionReceipt};

// 各測試案例從相同的空白 main 開始。範本經本版完整 migration，最後一條連線
// 關閉後才取出檔案。每個暫存目錄獨立開啟 WAL、建立 TEMP 稽核與後續資料。
pub fn open(path: &Path) -> StoreConnectionReceipt {
    static EMPTY: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let bytes = EMPTY.get_or_init(|| {
        let seed = tempfile::tempdir().unwrap();
        let path = seed.path().join("state.sqlite");
        let db = open_path(&path).unwrap();
        let busy: i64 = db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy, 0);
        drop(db);
        fs::read(path).unwrap()
    });
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o644);
    let mut file = options.create_new(true).write(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
    drop(file);
    open_path(path).unwrap()
}
