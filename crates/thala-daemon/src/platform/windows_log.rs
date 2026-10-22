#![cfg(windows)]
#![allow(unsafe_code)]
//! `--log-file` 的 stderr 轉接（規格 §3.9、§11.3；WP13）。
//!
//! 本檔由 `retention.rs` 以 `#[path]` 引入：unsafe 只留在 `platform/` 之下（`tests/lint.rs` 的
//! `unsafe_only_in_platform_modules`），而 `platform/mod.rs` 的模組宣告屬 WP0b 凍結結構，不在此增列。

use std::fs::File;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle};

use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};

/// 保留目前 stderr 的複本，再把行程的 stderr handle 指向 `target`。`target` 必須在轉接期間保持開啟
/// （`SetStdHandle` 不複製 handle）。回傳原本 stderr 的複本。
pub(crate) fn redirect_stderr(target: BorrowedHandle<'_>) -> io::Result<File> {
    let original = io::stderr().as_handle().try_clone_to_owned()?;
    replace_stderr(target)?;
    Ok(File::from(original))
}

/// 把行程的 stderr handle 指向 `target`（還原時傳原本 stderr 的複本）。
pub(crate) fn replace_stderr(target: BorrowedHandle<'_>) -> io::Result<()> {
    // SAFETY: `SetStdHandle` only records the handle value for later `GetStdHandle` calls. The caller
    // keeps `target` open for as long as it stays installed; std's `Stderr` looks the handle up on every
    // write, so no Rust-owned handle is invalidated.
    let result = unsafe { SetStdHandle(STD_ERROR_HANDLE, target.as_raw_handle()) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
