//! M5 WP8-4（§6.6 第 6 點、§13.4 worktree 摘要掛點）：job worktree 的 HEAD 與內容摘要，
//! 以及 `AgentExited` 與 `BeforeHarvest` 的 `WorktreeChanged` 判定。
//!
//! 摘要不得在 job 可控的 `.git` 上執行 git。job 可改寫 config、attributes 與 clean filter；
//! 若以 daemon 身分 `git add`，filter 會取得 Core 權限。HEAD 只從一般檔解析，
//! 內容摘要只讀工作樹檔案（不含 `.git`），不載入 job 的 Git 設定。
//! 三個檢查點各寫一列 `worktree_digests`（主鍵 `(job, attempt, checkpoint)`，列不可改寫）：
//! - `BeforeAgent`：launch 中 wrapper 啟動之前；
//! - `AgentExited`：程序樹確認結束後、任何讀取工作樹的 harvest 步驟之前；
//! - `BeforeHarvest`：harvest 讀取工作樹的前一刻。
//!
//! 容器部署（Core 讀不到 job worktree）的 `BeforeHarvest` 改走 `harvest_digest_events` 請求／答覆（rv5 #2，[`answer_harvest_request`]）；
//! 以下兩段只描述 Core 直接讀 worktree 的部署。
//! `BeforeHarvest` 若已有列（harvest 交易失敗後重試），不覆寫既有列，改把目前摘要與既有列比對；
//! 不同即視為重試期間的改動（fail-closed）。

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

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

/// §6.6 第 6 點：工作樹的 HEAD 與內容摘要。
/// `head_commit` 是 HEAD commit 的 40 碼十六進位 id；`tree_digest` 是工作樹內容的
/// sha256 十六進位字串，長度 64。兩者的比對契約與檢查點寫入規則不變。
///
/// 不在 job 可控的 `.git` 上執行 git：HEAD 只讀一般檔，內容摘要只讀工作樹檔案。
pub(crate) fn worktree_digest(
    worktree: &Path,
    _scratch_root: &Path,
) -> io::Result<(String, String)> {
    let head = resolve_head(worktree)?;
    let tree_digest = compute_worktree_tree_digest(worktree)?;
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

/// rv5 #2：root daemon 對一筆 harvest 前摘要請求重新計算摘要並答覆（容器部署；Core 讀不到 job 的 worktree）。
///
/// 每筆請求都重算，不沿用任何背景快取。`worktree` 為 `None`（無 worktree 列、路徑不安全）或摘要失敗時，
/// 寫持久化的 `failed` 答覆，harvest 端據此拒收成果並依 F-WSD1 處置，不會無限等待。
/// 首次 `done` 答覆同時補寫 `worktree_digests` 的 `BeforeHarvest` 列（供 doctor 與 parallel 窗口推導，已有列則保留）。
pub fn answer_harvest_request(
    connection: &Connection,
    job: &JobRef,
    request_seq: u32,
    worktree: Result<&Path, &str>,
    scratch_root: &Path,
    now: u64,
) -> io::Result<()> {
    let computed = match worktree {
        Ok(path) => worktree_digest(path, scratch_root).map_err(|error| error.to_string()),
        Err(detail) => Err(detail.to_owned()),
    };
    match &computed {
        Ok((head, tree)) => {
            thala_store::write::answer_harvest_digest(
                connection,
                job,
                request_seq,
                Ok((head, tree)),
                now,
            )
            .map_err(store_io)?;
            if load_row(connection, job, JobCheckpointKind::BeforeHarvest)?.is_none() {
                write_row(
                    connection,
                    job,
                    JobCheckpointKind::BeforeHarvest,
                    head.clone(),
                    tree.clone(),
                    now,
                )?;
            }
        }
        Err(detail) => {
            eprintln!(
                "[thala] harvest digest request {request_seq} failed for {}@{}: {detail}",
                job.job, job.attempt
            );
            thala_store::write::answer_harvest_digest(
                connection,
                job,
                request_seq,
                Err(detail),
                now,
            )
            .map_err(store_io)?;
        }
    }
    Ok(())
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
        detection_key: detection_key_for(verdict, 0, None), // WorktreeChanged 的鍵不含 witness epoch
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

/// 單一 git 中繼檔的讀取上限。超過則拒絕，避免 job 把 HEAD 或 packed-refs 換成超大檔。
const MAX_GIT_META_BYTES: u64 = 32 * 1024 * 1024;

/// 解析 job worktree 的 HEAD commit ID（40 碼十六進位）。
///
/// 只讀一般檔，不跟隨 `.git` 或中繼檔的符號連結，不執行 git。
fn resolve_head(worktree: &Path) -> io::Result<String> {
    let dot_git = worktree.join(".git");
    let metadata = fs::symlink_metadata(&dot_git).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(".git not found in {}", worktree.display()),
        )
    })?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing to follow a symlinked .git",
        ));
    }
    let git_dir = if metadata.is_file() {
        let content = read_regular_text(&dot_git)?;
        let target = content
            .trim()
            .strip_prefix("gitdir:")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid .git file"))?;
        let path = PathBuf::from(target.trim());
        if path.is_absolute() {
            path
        } else {
            worktree.join(path)
        }
    } else if metadata.is_dir() {
        dot_git
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            ".git is not a file or directory",
        ));
    };

    let git_dir = git_dir.canonicalize().unwrap_or(git_dir);
    let common_dir = match read_regular_text(git_dir.join("commondir")) {
        Ok(commondir) => {
            let path = PathBuf::from(commondir.trim());
            let full = if path.is_absolute() {
                path
            } else {
                git_dir.join(path)
            };
            full.canonicalize().unwrap_or(full)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => git_dir.clone(),
        Err(error) => return Err(error),
    };

    resolve_head_from_git_dir(&git_dir, &common_dir)
}

fn resolve_head_from_git_dir(git_dir: &Path, common_dir: &Path) -> io::Result<String> {
    let content = read_regular_text(git_dir.join("HEAD"))?;
    resolve_ref_target(git_dir, common_dir, content.trim(), 0)
}

/// 只讀一般檔。符號連結、fifo、裝置與超大檔都拒絕，避免 job 可控的 `.git` 堵住 daemon。
fn read_regular_text(path: impl AsRef<Path>) -> io::Result<String> {
    read_regular_text_if_present(path)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "git metadata file is missing"))
}

fn read_regular_text_if_present(path: impl AsRef<Path>) -> io::Result<Option<String>> {
    let path = path.as_ref();
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display()),
        ));
    }
    if metadata.len() > MAX_GIT_META_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds the git metadata size limit", path.display()),
        ));
    }
    let file = File::open(path)?;
    let mut buffer = String::new();
    file.take(MAX_GIT_META_BYTES + 1)
        .read_to_string(&mut buffer)?;
    if buffer.len() as u64 > MAX_GIT_META_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds the git metadata size limit", path.display()),
        ));
    }
    Ok(Some(buffer))
}

fn safe_ref_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains('\0') || name.contains('\\') {
        return false;
    }
    Path::new(name)
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
}

fn resolve_ref_target(
    git_dir: &Path,
    common_dir: &Path,
    target: &str,
    depth: usize,
) -> io::Result<String> {
    if depth > 10 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "symref loop or too deep",
        ));
    }
    if is_hex_sha40(target) {
        return Ok(target.to_ascii_lowercase());
    }
    let ref_name = target
        .strip_prefix("ref:")
        .map(|s| s.trim())
        .unwrap_or(target);
    if !safe_ref_name(ref_name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing to resolve a git ref outside the git directory",
        ));
    }

    // loose ref 先看 worktree 私有 git dir，再看 common dir。只接受一般檔。
    for dir in [git_dir, common_dir] {
        if let Some(content) = read_regular_text_if_present(dir.join(ref_name))? {
            return resolve_ref_target(git_dir, common_dir, content.trim(), depth + 1);
        }
    }
    for dir in [git_dir, common_dir] {
        if let Some(content) = read_regular_text_if_present(dir.join("packed-refs"))? {
            for line in content.lines() {
                let line = line.trim();
                if line.starts_with('#') || line.starts_with('^') || line.is_empty() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                if let (Some(sha), Some(name)) = (parts.next(), parts.next()) {
                    if name == ref_name && is_hex_sha40(sha) {
                        return Ok(sha.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("cannot resolve ref {ref_name}"),
    ))
}

fn is_hex_sha40(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// 直接自檔案系統計算工作樹內容摘要（Sha256 十六進位字串，長度 64）。
/// 不載入 job 的 Git 設定、不執行 filter、不處理 `.git` 目錄。
fn compute_worktree_tree_digest(worktree: &Path) -> io::Result<String> {
    if !worktree.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("worktree directory not found: {}", worktree.display()),
        ));
    }
    let mut entries = collect_worktree_entries(worktree)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (relative_path, mode, content_hash) in entries {
        hasher.update(mode.to_be_bytes());
        hasher.update(b" ");
        hasher.update(relative_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(content_hash);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 以堆積走訪工作樹。不遞迴，避免 job 用深目錄把 daemon 堆疊打爆。
/// 不跟隨目錄符號連結，也不進入任何名為 `.git` 的項目。
fn collect_worktree_entries(root: &Path) -> io::Result<Vec<(String, u32, Vec<u8>)>> {
    let mut entries = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            let relative_str = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");

            if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path)?;
                entries.push((
                    relative_str,
                    0o120000,
                    target.to_string_lossy().as_bytes().to_vec(),
                ));
            } else if metadata.is_dir() {
                entries.push((relative_str, 0o040000, Vec::new()));
                pending.push(path);
            } else if metadata.is_file() {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o111 != 0 {
                        0o100755
                    } else {
                        0o100644
                    }
                };
                #[cfg(not(unix))]
                let mode = 0o100644;

                let file_hash = hash_file_sha256(&path)?;
                entries.push((relative_str, mode, file_hash));
            }
        }
    }
    Ok(entries)
}

fn hash_file_sha256(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher.finalize().to_vec())
}

fn store_io(error: thala_store::connection::StoreError) -> io::Error {
    io::Error::other(error.to_string())
}
