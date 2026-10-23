//! M5 WP8-4（§6.6 第 6 點、§13.4 worktree 摘要掛點）：job worktree 的 HEAD 與內容摘要，
//! 以及 `AgentExited` 與 `BeforeHarvest` 的 `WorktreeChanged` 判定。
//!
//! 摘要以 daemon 私有的暫存 index 對整個工作樹執行 `git add -A` 後 `git write-tree`，job 自己的
//! index 不被讀寫。摘要只涵蓋工作樹內容（git 預設略過 `.gitignore` 忽略的檔案，不含 `.git`）。
//! 三個檢查點各寫一列 `worktree_digests`（主鍵 `(job, attempt, checkpoint)`，列不可改寫）：
//! - `BeforeAgent`：launch 中 wrapper 啟動之前；
//! - `AgentExited`：程序樹確認結束後、任何讀取工作樹的 harvest 步驟之前；
//! - `BeforeHarvest`：harvest 讀取工作樹的前一刻。
//!
//! `BeforeHarvest` 若已有列（harvest 交易失敗後重試），不覆寫既有列，改把目前摘要與既有列比對；
//! 不同即視為重試期間的改動（fail-closed）。

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;
use sha2::{Digest as _, Sha256};

use thala_domain::ids::{ClaimId, NonEmptyString, Seq};
use thala_domain::intervention::{
    detection_key_for, worktree_digest_verdict, InterventionActionKind, InterventionKind,
    InterventionRecord, InterventionSourceKind, JobCheckpointKind, WitnessVerdict,
    WorktreeDigestRecord,
};
use thala_domain::job::JobRef;
use thala_domain::measurement::TAXONOMY_REVISION;
use thala_git::cli::GitCli;

/// 單次 git 呼叫的期限（`git add -A` 在大型工作樹上可能耗時）。
const GIT_TIMEOUT: Duration = Duration::from_secs(300);

/// §6.6 第 6 點：工作樹的 HEAD 與內容摘要。`tree_digest` 是 `git write-tree` 輸出（tree 物件 id）的
/// sha256 十六進位字串，長度 64；`head_commit` 是 HEAD commit 的十六進位 id。暫存 index 建在
/// `scratch_root`（daemon 私有的 state 目錄，呼叫端傳入；daemon 函式庫不讀環境變數）底下。
pub(crate) fn worktree_digest(
    worktree: &Path,
    scratch_root: &Path,
) -> io::Result<(String, String)> {
    let head = git_in_worktree(worktree, None, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let scratch = PrivateIndexDir::create(scratch_root)?;
    let index = scratch.index();
    git_in_worktree(worktree, Some(&index), &["add", "-A"])?;
    let tree = git_in_worktree(worktree, Some(&index), &["write-tree"])?;
    let tree_digest = format!("{:x}", Sha256::digest(tree.as_bytes()));
    Ok((head, tree_digest))
}

/// 記錄單一檢查點（`BeforeAgent` 或 `AgentExited`）。該檢查點已有列時保留既有列（首次觀測為準）、不寫入。
/// 摘要失敗回傳 `Err`，不寫列；呼叫端決定如何處置（缺列由 [`before_harvest`] fail-closed 判定）。
pub fn record_checkpoint(
    connection: &Connection,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
    worktree: &Path,
    scratch_root: &Path,
    now: u64,
) -> io::Result<()> {
    if load_row(connection, job, checkpoint)?.is_some() {
        return Ok(());
    }
    let (head_commit, tree_digest) = worktree_digest(worktree, scratch_root)?;
    write_row(connection, job, checkpoint, head_commit, tree_digest, now)
}

/// `BeforeHarvest` 檢查點與判定（harvest 讀取工作樹的前一刻呼叫）。
///
/// - 尚無 `BeforeHarvest` 列且摘要可取得 → 寫入；摘要失敗 → 不寫列（缺列 fail-closed）。
/// - 已有 `BeforeHarvest` 列（重試）→ 目前摘要與既有列不同或取不到 → 視為重試期間的改動。
/// - 以 [`worktree_digest_verdict`] 判定（`AgentExited` 與 `BeforeHarvest` 不同或缺任一 → `WorktreeChanged`）；
///   完全沒有列也 fail-closed 判為 `WorktreeChanged`。
/// - 每個 `WorktreeChanged` 自動寫一列 `BreakGlass(DirectWorkspace)`（`detection_key`＝`worktree:<job>:<attempt>`，
///   同一偵測重掃不重寫）。job 標 suspect 與 doctor 衍生不在本函式範圍（規格 WP8-4「不做」）。
pub fn before_harvest(
    connection: &Connection,
    job: &JobRef,
    claim: &ClaimId,
    worktree: &Path,
    scratch_root: &Path,
    now: u64,
) -> io::Result<Vec<WitnessVerdict>> {
    let current = match worktree_digest(worktree, scratch_root) {
        Ok(digest) => Some(digest),
        Err(error) => {
            eprintln!(
                "[thala] before-harvest worktree digest unavailable for {}@{}: {error}",
                job.job, job.attempt
            );
            None
        }
    };
    let mut drift = false;
    match (
        load_row(connection, job, JobCheckpointKind::BeforeHarvest)?,
        current,
    ) {
        (None, Some((head, tree))) => write_row(
            connection,
            job,
            JobCheckpointKind::BeforeHarvest,
            head,
            tree,
            now,
        )?,
        (None, None) => {}
        (Some(existing), current) => {
            drift = match current {
                None => true,
                Some((head, tree)) => head != existing.head_commit || tree != existing.tree_digest,
            };
        }
    }
    let rows = load_job_rows(connection, job)?;
    let mut verdicts = worktree_digest_verdict(&rows);
    if verdicts.is_empty() && (drift || rows.is_empty()) {
        verdicts.push(WitnessVerdict::WorktreeChanged {
            job: job.clone(),
            from: JobCheckpointKind::AgentExited,
            to: JobCheckpointKind::BeforeHarvest,
        });
    }
    for verdict in &verdicts {
        if matches!(verdict, WitnessVerdict::WorktreeChanged { .. }) {
            record_detection(connection, claim, verdict, now)?;
        }
    }
    Ok(verdicts)
}

/// 自動寫一列 `BreakGlass(DirectWorkspace)`（§6.6 第 6 點）；`detection_key` 去重由 store 處理。
fn record_detection(
    connection: &Connection,
    claim: &ClaimId,
    verdict: &WitnessVerdict,
    now: u64,
) -> io::Result<()> {
    let detail = NonEmptyString::new(
        "worktree 摘要不一致：AgentExited 與 BeforeHarvest 不同或缺列（M5 §6.6 第 6 點）",
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    let record = InterventionRecord {
        id: String::new(),
        claim: Some(claim.clone()),
        freeze: None,
        taxonomy_revision: TAXONOMY_REVISION.into(),
        kind: InterventionKind::BreakGlass,
        source: InterventionSourceKind::DetectedByWitness,
        actions: BTreeSet::from([InterventionActionKind::DirectWorkspace]),
        detail,
        decision: None,
        op_id: None,
        signoff: None,
        detection_key: detection_key_for(verdict, None),
        occurred_unix: now,
        recorded_unix: now,
        recorded_seq: Seq(0),
    };
    thala_store::write::record_intervention(connection, &record, None).map_err(store_io)?;
    Ok(())
}

fn load_job_rows(connection: &Connection, job: &JobRef) -> io::Result<Vec<WorktreeDigestRecord>> {
    thala_store::facts::load_worktree_digests(connection, Some(job)).map_err(store_io)
}

fn load_row(
    connection: &Connection,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
) -> io::Result<Option<WorktreeDigestRecord>> {
    Ok(load_job_rows(connection, job)?
        .into_iter()
        .find(|row| row.checkpoint == checkpoint))
}

fn write_row(
    connection: &Connection,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
    head_commit: String,
    tree_digest: String,
    now: u64,
) -> io::Result<()> {
    thala_store::write::record_worktree_digest(
        connection,
        &WorktreeDigestRecord {
            job: job.clone(),
            checkpoint,
            head_commit,
            tree_digest,
            recorded_unix: now,
            recorded_seq: Seq(0),
        },
    )
    .map_err(store_io)?;
    Ok(())
}

/// 在 job worktree 執行 git（沿用 `thala-git` 的隔離：清除繼承的 GIT_* 狀態、`safe.directory`、空全域設定）。
/// `index` 為 Some 時以該暫存 index 執行（`GIT_INDEX_FILE`）。
fn git_in_worktree(worktree: &Path, index: Option<&Path>, args: &[&str]) -> io::Result<String> {
    let git = GitCli::open(worktree).map_err(git_io)?;
    let extra_env: Vec<(&str, OsString)> = index
        .map(|index| vec![("GIT_INDEX_FILE", index.as_os_str().to_os_string())])
        .unwrap_or_default();
    let output = git
        .run_with_timeout_env(args, GIT_TIMEOUT, &extra_env, true)
        .map_err(git_io)?;
    String::from_utf8(output.stdout)
        .map(|text| text.trim().to_owned())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// daemon 私有的暫存目錄（建在 `root` 底下、0700、名稱含 128 位隨機數、以 `create_dir` 獨占建立），內放暫存 index。
/// Drop 時整棵刪除。
struct PrivateIndexDir(PathBuf);

impl PrivateIndexDir {
    fn create(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        for _ in 0..16 {
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
            let hex: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
            let path = root.join(format!("thala-wt-digest-{hex}"));
            match fs::create_dir(&path) {
                Ok(()) => {
                    restrict_dir(&path)?;
                    return Ok(Self(path));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other(
            "cannot create the worktree digest scratch directory",
        ))
    }

    fn index(&self) -> PathBuf {
        self.0.join("index")
    }
}

impl Drop for PrivateIndexDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn restrict_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn restrict_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn git_io(error: thala_git::cli::GitCliError) -> io::Error {
    io::Error::other(error.to_string())
}

fn store_io(error: thala_store::connection::StoreError) -> io::Error {
    io::Error::other(error.to_string())
}
