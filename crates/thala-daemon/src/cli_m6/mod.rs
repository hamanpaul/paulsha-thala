//! M6 CLI 子命令（寫法比照 `cli_m5/mod.rs`）。`cli.rs` 只保留分派行。
//!
//! WP-B0：`scheduling`（調度策略的驗證、查詢與切換）。

use std::collections::BTreeMap;

use crate::cli::{CliError, Deferred};
use crate::config::DaemonConfig;

pub(crate) mod daily;
mod scheduling;
mod scheduling_performance;

/// M6 新增的頂層子命令。
#[derive(Debug, clap::Subcommand)]
pub(crate) enum M6Command {
    #[command(about = "調度策略：validate、show、history、apply、deactivate、daily")]
    Scheduling(Deferred<scheduling::SchedulingArgs>),
}

impl M6Command {
    pub(crate) fn run(
        &self,
        config: &DaemonConfig,
        _environment: &BTreeMap<String, String>,
    ) -> Result<String, CliError> {
        match self {
            Self::Scheduling(args) => scheduling::run(args, config),
        }
    }
}
