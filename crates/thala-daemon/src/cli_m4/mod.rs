//! M4 CLI 子命令預切檔（規格 §13.3）。各包只改自己的子檔；`cli.rs` 只保留分派行。
//!
//! WP0b：子命令皆為 clap stub，執行時回「尚未實作」並以非零退出碼結束（退出碼 2，同參數錯誤類）。

pub mod admin;
pub mod budget;
pub mod drain;
pub mod forge;
pub mod health;
pub mod intake;
pub mod release;
pub mod restore;
pub mod retention;
pub mod setup;
pub mod volume;

/// stub 子命令的回覆文字（CLI 錯誤訊息）。
pub(crate) const NOT_IMPLEMENTED: &str = "尚未實作";

/// M4 新增的頂層子命令（WP0b stub）。
#[derive(Debug, clap::Subcommand)]
pub(crate) enum M4Command {
    #[command(about = "初始化容器部署（尚未實作）")]
    Setup,
    #[command(about = "排空並暫停派工（尚未實作）")]
    Drain,
    #[command(about = "開放或關閉 intake（尚未實作）")]
    Intake,
    #[command(about = "release 管理（尚未實作）")]
    Release,
    #[command(about = "API budget 管理（尚未實作）")]
    Budget,
    #[command(about = "retention 與 log 管理（尚未實作）")]
    Retention,
    #[command(about = "forge 狀態（尚未實作）")]
    Forge,
    #[command(about = "容器健康判定（尚未實作）")]
    Health,
    #[command(about = "管理性檢查與修復（尚未實作）")]
    Admin,
    #[command(about = "volume 身分與還原（尚未實作）")]
    Volume,
    #[command(about = "還原備份（尚未實作）")]
    Restore,
}
