#![cfg(unix)]
#![allow(unsafe_code)]
//! `statvfs(3)` 的薄包裝（規格 §11.2 磁碟水位；WP13）。
//!
//! 本檔由 `disk.rs` 以 `#[path]` 引入：unsafe 只留在 `platform/` 之下（`tests/lint.rs` 的
//! `unsafe_only_in_platform_modules`），而 `platform/mod.rs` 的模組宣告屬 WP0b 凍結結構，不在此增列。

use std::ffi::CString;
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// 回傳 `(總量, 非特權可用量)`，單位 byte。可用量取 `f_bavail`（與 `df` 的 Avail 相同）。
pub(crate) fn statvfs_bytes(path: &Path) -> io::Result<(u64, u64)> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let mut buffer = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is a valid NUL-terminated C string that outlives the call, and `buffer`
    // points to writable memory sized for one `struct statvfs`, which the call fills on success.
    let result = unsafe { libc::statvfs(c_path.as_ptr(), buffer.as_mut_ptr()) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statvfs` returned 0, so it fully initialized `buffer`.
    let stats = unsafe { buffer.assume_init() };
    // The libc field widths differ between targets (u32 or u64); widen explicitly.
    #[allow(clippy::unnecessary_cast)]
    let (fragment, blocks, available) = (
        stats.f_frsize as u64,
        stats.f_blocks as u64,
        stats.f_bavail as u64,
    );
    Ok((
        blocks.saturating_mul(fragment),
        available.saturating_mul(fragment),
    ))
}
