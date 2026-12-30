//! 操作人只解除指定範圍。等待期間不持有設定鎖或資料庫交易。
use super::{
    open_checked_state, read_only_store, validate_claim_id, CliError, DaemonConfig, StoreError,
};
use std::time::{Duration, Instant};
use thala_domain::ids::Seq;
use thala_domain::projection::{PauseKey, PauseRecord, PauseRequestKind, PauseStateKind};
use thala_store::write::pauses::{self, PauseReceipt};

#[derive(Debug, clap::Args)]
#[group(required = true, multiple = false)]
struct ScopeArgs {
    #[arg(long, value_name = "ID")]
    claim: Option<String>,
    #[arg(long, value_name = "ID")]
    repo: Option<String>,
}

#[derive(Debug, clap::Args)]
pub(super) struct PauseArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    #[arg(long, value_name = "TEXT", help = "暫停理由，限 1 到 256 個字")]
    reason: String,
    #[arg(long, help = "等 Core 套用且目前步驟完成，逾時保留請求")]
    wait: bool,
    #[arg(
        long,
        requires = "wait",
        value_name = "SECS",
        help = "等候秒數，預設 120，0 只核對一次"
    )]
    timeout: Option<u64>,
}

#[derive(Debug, clap::Args)]
pub(super) struct ResumeArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    #[arg(long, value_name = "N", help = "只解除 opened_seq 相符的暫停")]
    expect_seq: Option<u64>,
}

impl ScopeArgs {
    fn key(&self, config: &DaemonConfig) -> Result<PauseKey, CliError> {
        if let Some(id) = &self.claim {
            validate_claim_id(id)?;
            return Ok(PauseKey::Claim(id.as_str().into()));
        }
        let id = self
            .repo
            .as_deref()
            .filter(|id| !id.is_empty() && config.registrations().any(|r| r.repo_id == *id))
            .ok_or(CliError::Rejected("repo 未登記"))?;
        Ok(PauseKey::Repo(id.into()))
    }
}

fn actor() -> Result<String, CliError> {
    #[cfg(unix)]
    let identity = format!("uid={}", crate::platform::unix::current_uid_gid().0);
    #[cfg(windows)]
    let identity = format!(
        "sid={}",
        crate::platform::windows_pipe::current_user_sid().map_err(|_| CliError::Io)?
    );
    Ok(format!("cli {identity}"))
}

fn error(err: StoreError) -> CliError {
    match err {
        StoreError::InvalidData(message) => CliError::ConfigRejected(message),
        StoreError::ReleaseSwitchInProgress => CliError::Rejected("維護中"),
        other => CliError::store_open(other),
    }
}

fn label(key: &PauseKey) -> String {
    match key {
        PauseKey::Claim(id) => format!("claim={id}"),
        PauseKey::Repo(id) => format!("repo={id}"),
    }
}

pub(super) fn state(p: &PauseRecord) -> &'static str {
    match p.state {
        PauseStateKind::Queued => "排隊中",
        PauseStateKind::Waiting => "等待目前步驟完成",
        PauseStateKind::Paused => "已暫停",
    }
}

pub(super) fn metadata(p: &PauseRecord) -> String {
    let action = match p.action {
        PauseRequestKind::Pause => "暫停",
        PauseRequestKind::Resume => "恢復",
    };
    let mut line = format!(
        "{action} {} opened_seq={} opened_by={} opened_unix={}",
        state(p),
        p.opened_seq.0,
        p.opened_by,
        p.opened_unix
    );
    if let Some(reason) = &p.reason {
        line.push_str(&format!(" 理由={reason}"));
    }
    if let Some(when) = p.applied_unix {
        line.push_str(&format!(" applied_unix={when}"));
    }
    let jobs = p
        .pending
        .jobs
        .iter()
        .map(|j| format!("{}@{}", j.job, j.attempt))
        .collect::<Vec<_>>();
    let operations = p
        .pending
        .git_operations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    format!(
        "{line} 尚未完成的 job=[{}] 未完成的 git 操作=[{}]",
        jobs.join(", "),
        operations.join(", ")
    )
}

pub(super) fn detail(p: &PauseRecord) -> String {
    format!("{} {}", label(&p.scope), metadata(p))
}

pub(super) fn start(
    config: &DaemonConfig,
    args: &PauseArgs,
) -> Result<(PauseKey, PauseReceipt), CliError> {
    let key = args.scope.key(config)?;
    let db = open_checked_state(config)?;
    let receipt = pauses::pause(&db, &key, &actor()?, &args.reason).map_err(error)?;
    Ok((key, receipt))
}

fn reply(key: &PauseKey, receipt: &PauseReceipt) -> String {
    let message = if receipt.changed {
        "已排入"
    } else if receipt.active.iter().any(|p| p.scope == *key) {
        "已有請求"
    } else {
        "已解除暫停"
    };
    let mut lines = vec![format!(
        "{} {message} changed={}",
        label(key),
        receipt.changed
    )];
    for p in &receipt.active {
        let prefix = if p.scope != *key && p.applied_seq.is_some() {
            "仍暫停 "
        } else {
            ""
        };
        lines.push(format!("{prefix}{}", detail(p)));
    }
    lines.join("\n")
}

pub(super) fn report(
    config: &DaemonConfig,
    args: PauseArgs,
    key: PauseKey,
    receipt: PauseReceipt,
) -> Result<String, CliError> {
    let reply = reply(&key, &receipt);
    if !args.wait {
        return Ok(reply);
    }
    let mut current = receipt
        .active
        .into_iter()
        .rev()
        .find(|p| p.scope == key)
        .ok_or(CliError::Store)?;
    let start = Instant::now();
    let timeout = Duration::from_secs(args.timeout.unwrap_or(120));
    while current.state != PauseStateKind::Paused {
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(CliError::PauseTimeout(format!(
                "{reply}\n等待逾時，請求仍有效。{}",
                detail(&current)
            )));
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
        let db = read_only_store(config)?;
        current = pauses::active(&db, Some(&key))
            .map_err(error)?
            .into_iter()
            .find(|p| p.opened_seq == current.opened_seq)
            .ok_or(CliError::Rejected("暫停請求已因恢復或結案而結束"))?;
    }
    Ok(format!("{reply}\n等待完成，{}", detail(&current)))
}

pub(super) fn resume(config: &DaemonConfig, args: ResumeArgs) -> Result<String, CliError> {
    let key = args.scope.key(config)?;
    let db = open_checked_state(config)?;
    let receipt = pauses::resume(&db, &key, &actor()?, args.expect_seq.map(Seq)).map_err(error)?;
    Ok(reply(&key, &receipt))
}
