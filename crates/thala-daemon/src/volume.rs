//! volume 身分檢查（規格 §5.6）。WP0b：骨架；實作屬 WP4a-2。

use std::io;

/// 啟動序列第 3 步（§5.2）。WP0b：no-op。
pub fn check_identity() -> io::Result<()> {
    Ok(())
}
