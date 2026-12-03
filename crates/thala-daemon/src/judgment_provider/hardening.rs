#![allow(unsafe_code)]
#![cfg_attr(not(test), allow(dead_code))]
//! 金鑰記憶體歸零（編排者 WP14-0 裁決 9）。
//!
//! WP14-29：`setrlimit(RLIMIT_CORE, 0)`／`prctl(PR_SET_DUMPABLE, 0)` 與只印位置與訊息字串的 panic hook
//! 也放此檔（§10.5 第 7 點）。crate 的 `unsafe_code = "deny"` 在此模組放行；daemon unsafe lint 只豁免這一路徑。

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

/// daemon 啟動即呼叫：`RLIMIT_CORE=0` 並關閉 dumpable，金鑰不會進入 core dump 或被同 UID 程序附加。
/// 非 unix 為 no-op。
pub fn harden_process() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is a fully initialised `rlimit` that lives for the whole call, and
        // `setrlimit` only reads through the pointer.
        if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `PR_SET_DUMPABLE` takes plain integer arguments and touches no caller memory.
        if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// 目前行程是否可傾印；只有 Linux 能查。
pub fn process_dumpable() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `PR_GET_DUMPABLE` takes plain integer arguments and touches no caller memory.
        let value = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
        (value >= 0).then_some(value != 0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// panic hook 只印執行緒名、位置與字串訊息；非字串 payload 只印佔位字樣，不印 Debug，也不印 backtrace。
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic payload>");
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        match info.location() {
            Some(location) => eprintln!(
                "thread '{name}' panicked at {}:{}:{}:\n{message}",
                location.file(),
                location.line(),
                location.column()
            ),
            None => eprintln!("thread '{name}' panicked:\n{message}"),
        }
    }));
}
