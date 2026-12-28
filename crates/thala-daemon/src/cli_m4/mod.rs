//! M4 CLI 子命令預切檔（規格 §13.3）。各包只改自己的子檔；`cli.rs` 只保留分派行。
//!
//! WP0b：所有子命令皆為 clap stub（`#[command(hide = true)]`），執行時回「尚未實作」並以退出碼 2 結束。
//! 各包實作時取消隱藏。

use std::collections::BTreeMap;

use crate::cli::{CliError, Deferred};
use crate::config::DaemonConfig;

pub mod admin;
pub mod budget;
pub mod drain;
pub mod forge;
pub mod health;
pub mod intake;
pub(crate) mod post_install_facts;
pub mod release;
pub mod restore;
pub mod retention;
pub(crate) mod retire_inventory;
pub mod setup;
pub mod volume;

/// stub 子命令的回覆文字（CLI 錯誤訊息）。
pub(crate) const NOT_IMPLEMENTED: &str = "尚未實作";

/// M4 新增的頂層子命令。每個變體包一個子檔的參數型別。
#[derive(Debug, clap::Subcommand)]
pub(crate) enum M4Command {
    #[command(about = "初始化容器部署（尚未實作）", hide = true)]
    Setup(setup::SetupArgs),
    #[command(about = "排空並暫停派工（尚未實作）", hide = true)]
    Drain(drain::DrainArgs),
    #[command(about = "開放或關閉 intake（尚未實作）", hide = true)]
    Intake(intake::IntakeArgs),
    #[command(about = "release 安裝、相容判定與採用管理")]
    Release(Deferred<release::ReleaseArgs>),
    #[command(about = "API budget 管理（尚未實作）", hide = true)]
    Budget(budget::BudgetArgs),
    #[command(about = "retention 與 log 管理（尚未實作）", hide = true)]
    Retention(retention::RetentionArgs),
    #[command(about = "forge 狀態（尚未實作）", hide = true)]
    Forge(forge::ForgeArgs),
    #[command(about = "容器健康判定")]
    Health(health::HealthArgs),
    #[command(about = "管理性檢查與修復")]
    Admin(Deferred<admin::AdminArgs>),
    #[command(about = "volume 身分與還原（尚未實作）", hide = true)]
    Volume(volume::VolumeArgs),
    #[command(about = "還原備份（尚未實作）", hide = true)]
    Restore(restore::RestoreArgs),
}

impl M4Command {
    /// 分派到各子檔的 `run`。新增子命令時只改這裡的一行與子檔本身。
    pub(crate) fn run(
        &self,
        config: &DaemonConfig,
        environment: &BTreeMap<String, String>,
    ) -> Result<String, CliError> {
        match self {
            Self::Setup(args) => setup::run(args, config, environment),
            Self::Drain(args) => drain::run(args, config, environment),
            Self::Intake(args) => intake::run(args, config, environment),
            Self::Release(args) => release::run(args, config, environment),
            Self::Budget(args) => budget::run(args, config, environment),
            Self::Retention(args) => retention::run(args, config, environment),
            Self::Forge(args) => forge::run(args, config, environment),
            Self::Health(args) => health::run(args, config, environment),
            Self::Admin(args) => admin::run(args, config, environment),
            Self::Volume(args) => volume::run(args, config, environment),
            Self::Restore(args) => restore::run(args, config, environment),
        }
    }
}
