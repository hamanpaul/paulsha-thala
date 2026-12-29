use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 只為刪除測試樹恢復擁有者的寫入權限，保留連結目標和其他帳號的權限。
pub fn make_tree_writable(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    // Windows 只解除唯讀屬性。Unix 另以 mode 只補擁有者寫入權限。
    #[cfg(windows)]
    #[allow(clippy::permissions_set_readonly_false)]
    if metadata.permissions().readonly() {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    if !metadata.is_dir() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode();
        if mode & 0o200 == 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200))?;
        }
    }
    for child in fs::read_dir(path)? {
        make_tree_writable(&child?.path())?;
    }
    Ok(())
}

/// 放在 TempDir 後宣告，確保先解除唯讀，再由 TempDir 移除。
pub struct WritableTreeGuard {
    root: PathBuf,
}

impl WritableTreeGuard {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }
}

impl Drop for WritableTreeGuard {
    fn drop(&mut self) {
        // 清理失敗時保留原始測試結果。
        let _ = make_tree_writable(&self.root);
    }
}
