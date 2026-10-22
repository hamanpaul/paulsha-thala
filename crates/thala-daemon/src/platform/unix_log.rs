#![cfg(unix)]
#![allow(unsafe_code)]
//! `--log-file` 的 stderr 轉接（規格 §3.9、§11.3；WP13）。
//!
//! 本檔由 `retention.rs` 以 `#[path]` 引入：unsafe 只留在 `platform/` 之下（`tests/lint.rs` 的
//! `unsafe_only_in_platform_modules`），而 `platform/mod.rs` 的模組宣告屬 WP0b 凍結結構，不在此增列。

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};

/// 保留目前 stderr 的複本（close-on-exec），再把 fd 2 指向 `target`。回傳原本 stderr 的複本。
pub(crate) fn redirect_stderr(target: BorrowedFd<'_>) -> io::Result<File> {
    let original = io::stderr().as_fd().try_clone_to_owned()?;
    replace_stderr(target)?;
    Ok(File::from(original))
}

/// 把 fd 2 指向 `target`（還原時傳原本 stderr 的複本）。
pub(crate) fn replace_stderr(target: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: `dup2` only duplicates descriptors. `target` is a valid open descriptor borrowed for the
    // duration of the call, and replacing descriptor 2 does not invalidate any Rust-owned handle
    // (std's `Stderr` writes to the raw descriptor number on every call).
    let result = unsafe { libc::dup2(target.as_raw_fd(), libc::STDERR_FILENO) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
