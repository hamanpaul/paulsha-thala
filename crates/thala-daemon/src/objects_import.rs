//! attempt object 目錄的匯入與 builder 量測的 object context（規格 §8.5、D-2）。WP0b：骨架；實作屬 WP8。

use std::collections::BTreeMap;
use std::io;

use thala_domain::job::JobRef;
use thala_domain::job::LaunchRecord;

/// harvest 在第一個需要新物件的共用 repo 查詢之前匯入 attempt 物件（§13.6 第 27 列）。WP0b：no-op。
pub fn import_attempt(job: &JobRef, launch: &LaunchRecord) -> io::Result<()> {
    let _ = (job, launch);
    Ok(())
}

/// builder 量測時的 object context（額外環境變數）。Local 部署回空。WP0b：恆回空。
pub fn object_context(launch: &LaunchRecord) -> io::Result<BTreeMap<String, String>> {
    let _ = launch;
    Ok(BTreeMap::new())
}
