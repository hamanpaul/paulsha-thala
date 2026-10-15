//! 逐 attempt 的憑證授予（規格 §8.4、D-22）。WP0b：骨架；實作屬 WP8。

use std::io;

use thala_domain::job::JobRef;

/// launch 準備時把授予的憑證物化到 job HOME（§13.5；WP0b：no-op）。
pub fn materialize(job: &JobRef) -> io::Result<()> {
    let _ = job;
    Ok(())
}

/// 收取交易提交後撤銷授予（§13.5；WP0b：no-op）。
pub fn revoke(job: &JobRef) -> io::Result<()> {
    let _ = job;
    Ok(())
}
