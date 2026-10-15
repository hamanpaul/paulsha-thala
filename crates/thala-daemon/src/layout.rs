//! root 布局檢查與建立（規格 §5.2 第 4 步、§8.2）。WP0b：骨架；實作屬 WP4a-2（objects 布局由 WP8 補）。

use std::io;

/// 啟動序列第 4 步（§5.2）。WP0b：no-op。
pub fn ensure_missing() -> io::Result<()> {
    Ok(())
}
