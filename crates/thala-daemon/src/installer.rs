//! Host-side C9 replacement installer. Journal and kernel lock never live in either database.
use thala_domain::release::VolumeSetKey;
use thala_domain::replacement_fence::{InstallProgressRecord, LegacyScanRecord};

/// M6 舊系統介面（§7.2）：由 fixture 與正式 cortex adapter 實作；正式 adapter 不建立 fence。
pub trait LegacyAdapterPort {
    /// 第 2 步停用所有已知入口（服務、timer、程式讀取與搜尋路徑、存活投遞程序），逐項記錄原狀。
    fn disable_entrypoints(&self) -> Result<(), InstallerError>;
    /// 第 3 步逐入口確認停用生效，回傳（入口、已確認停用）。
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError>;
    fn stop_and_disable(&self) -> Result<(), InstallerError>;
    fn shutdown_acknowledged(&self, timeout_secs: u64) -> Result<bool, InstallerError>;
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError>;
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError>;
    fn remove_all(&self) -> Result<(), InstallerError>;
    fn verify_absent(&self) -> Result<bool, InstallerError>;
    /// 僅在第 10 步之前，依記錄的原狀恢復入口。
    fn reenable_entrypoints(&self) -> Result<(), InstallerError>;
    fn restart_period_secs(&self) -> u64;
}

/// 交接用產物身分：皆為 64 個小寫十六進位字元，不含 `sha256:` 前綴。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffArtifactRecord {
    pub image_digest: String,
    pub binary_digest: Option<String>,
}

/// Idempotent target operations, implemented through the host's thala-ctl (§4.11).
pub trait InstallTargetPort {
    fn db_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(None)
    }
    fn verify_clean_state(&self, _progress: &InstallProgressRecord) -> Result<(), InstallerError> {
        self.initialize_clean_state()
    }
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(None)
    }
    fn prepare_smoke(
        &self,
        _progress: &InstallProgressRecord,
    ) -> Result<Option<String>, InstallerError> {
        Ok(None)
    }
    fn install(&self, progress: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError>;
    fn seed_repo(&self) -> Result<(), InstallerError>;
    fn initialize_clean_state(&self) -> Result<(), InstallerError>;
    fn doctor_clean(&self) -> Result<bool, InstallerError>;
    fn health(&self) -> Result<bool, InstallerError>;
    fn submit_smoke(&self, progress: &InstallProgressRecord) -> Result<(), InstallerError>;
    fn submit_smoke_timeout(
        &self,
        progress: &InstallProgressRecord,
        _timeout: std::time::Duration,
    ) -> Result<(), InstallerError> {
        self.submit_smoke(progress)
    }
    fn smoke_done(&self, progress: &InstallProgressRecord) -> Result<bool, InstallerError>;
    fn smoke_done_timeout(
        &self,
        progress: &InstallProgressRecord,
        _timeout: std::time::Duration,
    ) -> Result<bool, InstallerError> {
        self.smoke_done(progress)
    }
    fn enable_intake(&self) -> Result<(), InstallerError>;
    /// 安裝後驗證：讀取實測值。預設不支援。
    #[cfg(unix)]
    fn post_install_facts(
        &self,
        _target_branch: &str,
    ) -> Result<crate::cli_m4::post_install_facts::PostInstallFactsRecord, InstallerError> {
        Err(unsupported_post_install())
    }
    /// 交接用產物身分（只讀）。預設不支援。
    fn handoff_artifact(&self) -> Result<HandoffArtifactRecord, InstallerError> {
        Err(InstallerError::Adapter("此目標不支援交接產物身分".into()))
    }
    /// 目前 runtime 的實例識別。預設不支援。
    fn runtime_instance_id(&self) -> Result<String, InstallerError> {
        Err(unsupported_post_install())
    }
    /// 重啟目標。預設不支援。
    fn restart(&self) -> Result<(), InstallerError> {
        Err(unsupported_post_install())
    }
}

fn unsupported_post_install() -> InstallerError {
    InstallerError::Adapter("此目標不支援安裝後驗證".into())
}

#[derive(Debug, thiserror::Error)]
pub enum InstallerError {
    #[error("installer lock 已被持有")]
    LockHeld,
    #[error("legacy adapter：{0}")]
    Adapter(String),
    #[error("journal：{0}")]
    Journal(String),
    #[error("目標路徑不在 adapter 宣告的根目錄內")]
    OutsideRoot,
}

#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod cortex;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_tests.rs"]
mod cortex_tests;
/// 安裝後驗證的預期值比較（純函式）。
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod post_install;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/post_install_tests.rs"]
mod post_install_tests;

/// cortex 停用清冊與計畫（純函式）。
pub mod cortex_disable;
#[cfg(test)]
#[path = "installer/cortex_disable_tests.rs"]
mod cortex_disable_tests;
// 停用操作使用與 rooted 相同的條件編譯。

/// cortex 停用操作編排。
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod cortex_disable_exec;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_disable_exec_tests.rs"]
mod cortex_disable_exec_tests;
#[rustfmt::skip]
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod cortex_freeze;
#[rustfmt::skip]
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_freeze_tests.rs"]
mod cortex_freeze_tests;
#[rustfmt::skip]
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod cortex_rehearse;
#[rustfmt::skip]
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_rehearse_tests.rs"]
mod cortex_rehearse_tests;
/// cortex 未收斂外部效果只讀掃描（M6 D1-2）。
pub mod cortex_effects;
#[cfg(test)]
#[path = "installer/cortex_effects_tests.rs"]
mod cortex_effects_tests;
/// cortex Git 清理清單與判定（純函式）。
pub mod cortex_git;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod cortex_git_exec;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_git_exec_tests.rs"]
mod cortex_git_exec_tests;
#[cfg(test)]
#[path = "installer/cortex_git_tests.rs"]
mod cortex_git_tests;
/// cortex 固定盤點與清單契約（只含格式與驗證，無 I/O）。
pub mod cortex_inventory;
/// cortex 移除計畫與判定（純函式）。
pub mod cortex_removal;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod cortex_removal_exec;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_removal_exec_tests.rs"]
mod cortex_removal_exec_tests;
#[cfg(test)]
#[path = "installer/cortex_removal_tests.rs"]
mod cortex_removal_tests;
/// cortex 未決工作只讀掃描器（M6 D1-2）。
pub mod cortex_scan;
#[cfg(test)]
#[path = "installer/cortex_scan_tests.rs"]
mod cortex_scan_tests;
/// cortex live writer 只讀偵測與 LegacyScanRecord 組合（M6 D1-2）。
pub mod cortex_writers;
#[cfg(test)]
#[path = "installer/cortex_writers_tests.rs"]
mod cortex_writers_tests;
/// 舊環境退役計畫與判定（純函式）。
#[rustfmt::skip]
pub mod retire;
#[rustfmt::skip]
#[cfg(test)]
#[path = "installer/retire_tests.rs"]
mod retire_tests;
// 摘要與長度均取自同一次讀取。交接與退役各自依原有路徑規則開檔。
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
fn file_sha256(mut file: std::fs::File) -> std::io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    use std::io::{ErrorKind, Read};
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut bytes = 0;
    loop {
        let n = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buffer[..n]);
        bytes += n as u64;
    }
    Ok((
        thala_domain::digest::Digest(hash.finalize().into()).to_string(),
        bytes,
    ))
}

#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod retire_exec;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/retire_exec_tests.rs"]
mod retire_exec_tests;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
mod retire_ports;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/retire_ports_tests.rs"]
mod retire_ports_tests;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
mod retire_stage;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/retire_stage_tests.rs"]
mod retire_stage_tests;
#[rustfmt::skip]
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
mod replacement_journal;
#[rustfmt::skip]
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/replacement_journal_tests.rs"]
mod replacement_journal_tests;
#[cfg(all(test, unix, feature = "test-support"))]
use host::handoff;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
#[path = "installer/host.rs"]
mod host;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub use host::run_cli;
#[cfg(all(unix, feature = "test-support"))]
pub use host::run_fake_legacy;
#[cfg(all(unix, feature = "test-support"))]
pub use host::run_fixture_cli;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod direct_target;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/direct_target_tests.rs"]
mod direct_target_tests;
#[cfg(all(unix, feature = "test-support"))]
#[path = "installer/fixture.rs"]
mod fixture;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
mod rooted;
#[cfg(all(unix, any(feature = "test-support", feature = "replacement-install")))]
pub mod smoke_submit;
#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/smoke_submit_tests.rs"]
mod smoke_submit_tests;
#[cfg(all(unix, feature = "test-support"))]
use fixture::*;
#[cfg(all(test, unix, feature = "test-support"))]
use host::*;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/tests.rs"]
mod tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/host_formal_tests.rs"]
mod host_formal_tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/host_cortex_tests.rs"]
mod host_cortex_tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/host_resume_tests.rs"]
mod host_resume_tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/host_post_install_tests.rs"]
mod host_post_install_tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/cortex_rehearsal_tests.rs"]
mod cortex_rehearsal_tests;

#[cfg(all(test, unix))]
#[path = "installer/test_exec.rs"]
mod test_exec;

#[cfg(all(
    unix,
    not(any(feature = "test-support", feature = "replacement-install"))
))]
/// Release builds physically contain no legacy adapter or installer I/O engine.
pub fn run_cli(
    arguments: Vec<std::ffi::OsString>,
    _environment: std::collections::BTreeMap<String, String>,
    _current_dir: std::path::PathBuf,
) -> u8 {
    match arguments.get(1).and_then(|s| s.to_str()) {
        Some("--build-info") => {
            println!(
                "{}",
                serde_json::json!({"build_flavor":"release", "source_tree":option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown")})
            );
            0
        }
        Some("--list-adapters") => {
            println!("M4 無正式 legacy adapter（M6）");
            0
        }
        Some("--help" | "-h") => {
            println!(
                "thala-installer run|resume --recover|abort|status\nM4 無正式 legacy adapter（M6）"
            );
            0
        }
        _ => {
            eprintln!("M4 無正式 legacy adapter（M6）");
            2
        }
    }
}

#[cfg(all(test, unix, not(feature = "test-support")))]
#[test]
fn c9_installer_kill_point_is_test_support_only() {
    let mut environment = std::collections::BTreeMap::new();
    environment.insert("THALA_INSTALLER_KILL_POINT".to_owned(), "fence".to_owned());
    environment.insert("THALA_INSTALLER_KILL_SEQ".to_owned(), "1".to_owned());
    let code = run_cli(
        vec!["thala-installer".into(), "not-a-command".into()],
        environment,
        std::path::PathBuf::from("."),
    );
    assert_eq!(code, 2);
}

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/handoff_tests.rs"]
mod handoff_tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "installer/host_marker_tests.rs"]
mod host_marker_tests;
