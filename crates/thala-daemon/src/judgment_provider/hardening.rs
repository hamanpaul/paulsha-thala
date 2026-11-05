#![allow(unsafe_code)]
#![cfg_attr(not(test), allow(dead_code))]
//! 金鑰記憶體歸零（編排者 WP14-0 裁決 9）。
//!
//! `setrlimit`／`prctl` 也放此檔，由後續子任務接上。本子任務只交付 `write_volatile` 歸零。
//! crate 的 `unsafe_code = "deny"` 在此模組放行；daemon unsafe lint 只豁免這一路徑。

use std::sync::atomic::{compiler_fence, Ordering};

/// 逐位元組以 `write_volatile` 寫 0，最後加 `compiler_fence(SeqCst)`，避免歸零被刪掉。
pub(crate) fn zero_secret(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is one aligned, writable `u8` inside this slice. The volatile store
        // writes zero through that address and does not create an aliasing reference.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}
