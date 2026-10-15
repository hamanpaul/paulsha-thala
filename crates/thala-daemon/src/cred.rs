//! 憑證 host 來源與 tmpfs 快取（規格 §6.2、§8.4、D-3）。WP0b：快取 API 簽名凍結，實作屬 WP5。

use std::io;
use std::path::{Path, PathBuf};

/// 啟動序列第 7 步（§5.2）。WP0b：no-op。
pub fn initial_sync() -> io::Result<()> {
    Ok(())
}

/// 快取檔路徑（`<cache_dir>/<name>`）。
pub fn cache_file(cache_dir: &Path, name: &str) -> PathBuf {
    cache_dir.join(name)
}

/// 讀取快取內容；不存在回 `None`。WP0b：恆回 `None`。
pub fn read_cached(cache_dir: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let _ = (cache_dir, name);
    Ok(None)
}

/// 由 host 來源目錄同步到快取（新增、變更、刪除）。WP0b：no-op。
pub fn sync_from_source(source_dir: &Path, cache_dir: &Path) -> io::Result<()> {
    let _ = (source_dir, cache_dir);
    Ok(())
}
