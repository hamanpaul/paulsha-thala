//! 操作人只解除指定範圍。等待期間不持有設定鎖或資料庫交易。
use super::{
    open_checked_state, read_only_store, validate_claim_id, CliError, DaemonConfig, StoreError,
};
use std::time::{Duration, Instant};
use thala_domain::ids::Seq;
use thala_domain::projection::{PauseKey, PauseRecord};
use thala_store::write::pauses::{self, PausePendingRecord, PauseReceipt};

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
    #[arg(long, help = "等本次列出的工作完成，逾時保留暫停")]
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

pub(super) fn metadata(p: &PauseRecord) -> String {
    format!(
        "opened_seq={} opened_by={} opened_unix={} 理由={}",
        p.opened_seq.0, p.opened_by, p.opened_unix, p.reason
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

fn pending(p: &PausePendingRecord) -> String {
    let jobs = p
        .jobs
        .iter()
        .map(|j| format!("{}@{}", j.job, j.attempt))
        .collect::<Vec<_>>();
    let merges = p.merges.iter().map(ToString::to_string).collect::<Vec<_>>();
    format!(
        "執行中的 job=[{}] 合併操作=[{}]",
        jobs.join(", "),
        merges.join(", ")
    )
}

pub(super) fn report(
    config: &DaemonConfig,
    args: PauseArgs,
    key: PauseKey,
    receipt: PauseReceipt,
) -> Result<String, CliError> {
    let mut lines = vec![format!(
        "{} 已暫停 changed={}",
        label(&key),
        receipt.changed
    )];
    lines.extend(receipt.active.iter().map(detail));
    let mut remaining = receipt.pending;
    lines.push(pending(&remaining));
    if args.wait {
        let start = Instant::now();
        let timeout = Duration::from_secs(args.timeout.unwrap_or(120));
        while !remaining.jobs.is_empty() || !remaining.merges.is_empty() {
            let Some(left) = timeout.checked_sub(start.elapsed()) else {
                lines.push(format!("等待逾時，未解除暫停。尚在{}", pending(&remaining)));
                return Err(CliError::PauseTimeout(lines.join("\n")));
            };
            std::thread::sleep(left.min(Duration::from_millis(100)));
            let db = read_only_store(config)?;
            let current = pauses::pending(&db, &key).map_err(error)?;
            remaining.jobs.retain(|j| current.jobs.contains(j));
            remaining.merges.retain(|op| current.merges.contains(op));
        }
        lines.push("等待完成".into());
    }
    Ok(lines.join("\n"))
}

pub(super) fn resume(config: &DaemonConfig, args: ResumeArgs) -> Result<String, CliError> {
    let key = args.scope.key(config)?;
    let db = open_checked_state(config)?;
    let receipt = pauses::resume(&db, &key, &actor()?, args.expect_seq.map(Seq)).map_err(error)?;
    let mut lines = vec![format!(
        "{} 已解除暫停 changed={}",
        label(&key),
        receipt.changed
    )];
    lines.extend(
        receipt
            .active
            .iter()
            .map(|p| format!("仍暫停 {}", detail(p))),
    );
    Ok(lines.join("\n"))
}
