//! attempt object 目錄的匯入與 builder 量測的 object context（規格 §8.5、D-2）。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::ids::CommitId;
use thala_domain::job::{JobRef, LaunchRecord};
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_git::cli::GitCli;

use crate::config::RuntimePaths;

const OBJECT_DIRECTORY: &str = "GIT_OBJECT_DIRECTORY";
const ALTERNATE_DIRECTORIES: &str = "GIT_ALTERNATE_OBJECT_DIRECTORIES";

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static SKIP_ATTEMPT_LSTAT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test hook for F-ISO17: let a FIFO reach `pack-objects` so the timeout layer can be observed.
#[cfg(any(test, feature = "test-support"))]
pub fn test_skip_attempt_lstat(skip: bool) {
    SKIP_ATTEMPT_LSTAT.set(skip);
}

fn lstat_skipped() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    {
        SKIP_ATTEMPT_LSTAT.get()
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        false
    }
}

/// harvest 在第一個需要新物件的共用 repo 查詢之前匯入 attempt 物件（§13.6 第 27 列）。
///
/// 回傳 `Ok(true)` 表示匯入並通過嚴格檢查（或 Local 部署不需匯入）；`Ok(false)` 表示拒絕
/// （呼叫端走 `Failed(BranchMutation)`）；`Err` 為本機 IO 錯誤。拒絕時寫 doctor
/// `ObjectImportRejected`。
pub fn import_attempt(
    connection: &Connection,
    git: &GitCli,
    paths: &RuntimePaths,
    timeout_secs: u64,
    job: &JobRef,
    launch: &LaunchRecord,
) -> io::Result<bool> {
    if crate::uid_lease::active_lease_identity(connection, job)?.is_none() {
        return Ok(true);
    }
    let context = object_context(launch)?;
    if context.is_empty() {
        return Ok(true);
    }
    let Some(attempt) = context.get(OBJECT_DIRECTORY).map(PathBuf::from) else {
        return Ok(true);
    };
    let timeout = Duration::from_secs(timeout_secs.max(1));
    let reject = |detail: String| {
        record_import_rejected(paths, launch, &detail);
        Ok(false)
    };
    if !lease_processes_cleared(connection, job)? {
        return reject("UID lease 尚未確認無存活程序，拒絕匯入".into());
    }
    if let Err(error) = validate_attempt_object_dir(&attempt) {
        return reject(error.to_string());
    }
    let shared = shared_objects(git, &context);
    let worktree = launch
        .worktree_path
        .as_deref()
        .map(Path::new)
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "builder launch 沒有 worktree")
        })?;
    let env = context_env(&context);
    let head = match git.head_commit_with_context(worktree, &env, timeout) {
        Ok(head) => head,
        Err(error) => return reject(format!("解析 HEAD 失敗：{error}")),
    };
    let Some(head) = head else {
        return reject("object context 下無法解析 HEAD".into());
    };
    let rev_text = match rev_list_text(connection, git, job, launch, &head, &env, timeout) {
        Ok(text) => text,
        Err(error) => return reject(error.to_string()),
    };
    let empty = match rev_list_is_empty(git, &rev_text, &env, timeout) {
        Ok(empty) => empty,
        Err(error) => return reject(format!("列舉新物件失敗：{error}")),
    };
    if empty {
        return Ok(true);
    }
    let quarantine = Path::new(&paths.import_quarantine_root).join(attempt_key(job));
    if let Err(error) = prepare_quarantine(&quarantine) {
        return reject(error.to_string());
    }
    let imported = thala_git::object_import::import_revs_to_quarantine(
        git,
        &rev_text,
        &attempt,
        &shared,
        &quarantine,
        timeout,
    );
    if let Err(error) = imported {
        let _ = fs::remove_dir_all(&quarantine);
        return reject(format!("嚴格匯入失敗：{error}"));
    }
    if let Err(error) = publish_quarantine_packs(&quarantine, &shared) {
        let _ = fs::remove_dir_all(&quarantine);
        return reject(format!("匯入後搬移 pack 失敗：{error}"));
    }
    let _ = fs::remove_dir_all(&quarantine);
    Ok(true)
}

/// builder 量測時的 object context（額外環境變數）。沒有 attempt 目錄變數時回空。
pub fn object_context(launch: &LaunchRecord) -> io::Result<BTreeMap<String, String>> {
    let mut context = BTreeMap::new();
    if let Some(directory) = launch.env.get(OBJECT_DIRECTORY) {
        if !directory.is_empty() {
            context.insert(OBJECT_DIRECTORY.to_owned(), directory.clone());
        }
    }
    if let Some(alternates) = launch.env.get(ALTERNATE_DIRECTORIES) {
        if !alternates.is_empty() {
            context.insert(ALTERNATE_DIRECTORIES.to_owned(), alternates.clone());
        }
    }
    Ok(context)
}

pub(crate) fn context_env(context: &BTreeMap<String, String>) -> Vec<(&str, OsString)> {
    context
        .iter()
        .map(|(key, value)| (key.as_str(), OsString::from(value)))
        .collect()
}

pub(crate) fn validate_attempt_object_dir(root: &Path) -> io::Result<()> {
    if lstat_skipped() {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(root).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("attempt object 目錄無法 lstat {}: {error}", root.display()),
        )
    })?;
    if !metadata.file_type().is_dir() {
        return Err(rejected(root, "attempt object 目錄不是真實目錄"));
    }
    walk_attempt(root, root)
}

fn walk_attempt(root: &Path, directory: &Path) -> io::Result<()> {
    let relative = directory
        .strip_prefix(root)
        .unwrap_or(Path::new(""))
        .components()
        .count();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let metadata = fs::symlink_metadata(&path)?;
        let file_type = metadata.file_type();
        if unsafe_file_type(&file_type) {
            return Err(rejected(&path, "symlink、FIFO、socket 或裝置"));
        }
        if relative == 0 {
            if name == "pack" || name == "info" {
                if !file_type.is_dir() {
                    return Err(rejected(&path, "必須是目錄"));
                }
                validate_special_dir(&path, &name)?;
                continue;
            }
            if file_type.is_dir() && is_hex(&name) && name.len() == 2 {
                validate_fanout(&path)?;
                continue;
            }
            return Err(rejected(&path, "頂層名稱非預期"));
        }
        return Err(rejected(&path, "attempt object 目錄結構非預期"));
    }
    Ok(())
}

fn validate_special_dir(directory: &Path, kind: &str) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let metadata = fs::symlink_metadata(&path)?;
        let file_type = metadata.file_type();
        if unsafe_file_type(&file_type) || !file_type.is_file() {
            return Err(rejected(&path, "不是一般檔"));
        }
        if kind == "info" && name.to_ascii_lowercase().contains("alternates") {
            return Err(rejected(&path, "info 名稱含 alternates"));
        }
        if kind == "pack" && !valid_pack_name(&name) {
            return Err(rejected(&path, "pack 檔名非預期"));
        }
    }
    Ok(())
}

fn validate_fanout(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let metadata = fs::symlink_metadata(&path)?;
        let file_type = metadata.file_type();
        if unsafe_file_type(&file_type) || !file_type.is_file() {
            return Err(rejected(&path, "fan-out 項目不是一般檔"));
        }
        if name.len() != 38 || !is_hex(&name) {
            return Err(rejected(&path, "fan-out 檔名不是 38 位 hex"));
        }
    }
    Ok(())
}

fn unsafe_file_type(file_type: &fs::FileType) -> bool {
    if file_type.is_symlink() {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if file_type.is_fifo()
            || file_type.is_socket()
            || file_type.is_block_device()
            || file_type.is_char_device()
        {
            return true;
        }
    }
    false
}

fn valid_pack_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("pack-") else {
        return false;
    };
    let Some((hex, suffix)) = rest.rsplit_once('.') else {
        return false;
    };
    matches!(suffix, "pack" | "idx" | "rev") && !hex.is_empty() && is_hex(hex)
}

fn is_hex(value: &str) -> bool {
    value.chars().all(|character| character.is_ascii_hexdigit())
}

fn rejected(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("ObjectImportRejected: {} ({reason})", path.display()),
    )
}

fn lease_processes_cleared(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    let cleared: Option<Option<i64>> = connection
        .query_row(
            "SELECT processes_cleared_seq FROM uid_leases
             WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(matches!(cleared, Some(Some(_))))
}

fn shared_objects(git: &GitCli, context: &BTreeMap<String, String>) -> PathBuf {
    context
        .get(ALTERNATE_DIRECTORIES)
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| git.repo_dir.join(".git").join("objects"))
}

fn rev_list_text(
    connection: &Connection,
    git: &GitCli,
    job: &JobRef,
    launch: &LaunchRecord,
    head: &CommitId,
    env: &[(&str, OsString)],
    timeout: Duration,
) -> io::Result<String> {
    let mut lines = vec![head.as_ref().to_owned(), "--not".to_owned()];
    if let Some(launch_commit) = &launch.launch_commit {
        lines.push(launch_commit.as_ref().to_owned());
    }
    let claim: Option<String> = connection
        .query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?;
    if let Some(claim) = claim {
        let branch: Option<String> = connection
            .query_row(
                "SELECT target_branch FROM claims WHERE claim_id = ?1",
                params![claim],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| io::Error::other(error.to_string()))?;
        if let Some(branch) = branch {
            push_resolved(git, &format!("refs/heads/{branch}"), &mut lines, timeout)?;
        }
        push_query_refs(
            connection,
            git,
            "SELECT ref_name FROM candidate_refs WHERE claim_id = ?1 AND recycled_by IS NULL",
            &claim,
            &mut lines,
            timeout,
        )?;
        push_query_refs(
            connection,
            git,
            "SELECT ref_name FROM ship_refs WHERE claim_id = ?1 AND recycled_seq IS NULL",
            &claim,
            &mut lines,
            timeout,
        )?;
    }
    let _ = env;
    if lines.len() == 2 {
        lines.pop();
    }
    Ok(lines.join("\n") + "\n")
}

fn push_query_refs(
    connection: &Connection,
    git: &GitCli,
    sql: &str,
    claim: &str,
    lines: &mut Vec<String>,
    timeout: Duration,
) -> io::Result<()> {
    let mut statement = connection
        .prepare(sql)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let names = statement
        .query_map(params![claim], |row| row.get::<_, String>(0))
        .map_err(|error| io::Error::other(error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| io::Error::other(error.to_string()))?;
    for name in names {
        push_resolved(git, &name, lines, timeout)?;
    }
    Ok(())
}

fn push_resolved(
    git: &GitCli,
    revision: &str,
    lines: &mut Vec<String>,
    timeout: Duration,
) -> io::Result<()> {
    match git.resolve_commit_with_context(None, &format!("{revision}^{{commit}}"), &[], timeout) {
        Ok(Some(commit)) => lines.push(commit.as_ref().to_owned()),
        Ok(None) => {}
        Err(error) => {
            let text = error.to_string();
            if text.contains("timed out") {
                return Err(io::Error::other(text));
            }
        }
    }
    Ok(())
}

fn rev_list_is_empty(
    git: &GitCli,
    rev_text: &str,
    env: &[(&str, OsString)],
    timeout: Duration,
) -> io::Result<bool> {
    let mut args = vec![OsString::from("rev-list"), OsString::from("--objects")];
    let mut seen_not = false;
    for line in rev_text.lines().filter(|line| !line.is_empty()) {
        if line == "--not" {
            if !seen_not {
                args.push(OsString::from("--not"));
                seen_not = true;
            }
            continue;
        }
        args.push(OsString::from(line));
    }
    let output = git
        .run_with_timeout_env(args, timeout, env, true)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(output.stdout.iter().all(|byte| byte.is_ascii_whitespace()))
}

fn prepare_quarantine(quarantine: &Path) -> io::Result<()> {
    if quarantine.exists() {
        fs::remove_dir_all(quarantine)?;
    }
    if let Some(parent) = quarantine.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir_all(quarantine.join("pack"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(quarantine, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn publish_quarantine_packs(quarantine: &Path, shared: &Path) -> io::Result<()> {
    let source = quarantine.join("pack");
    let destination = shared.join("pack");
    fs::create_dir_all(&destination)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&destination, fs::Permissions::from_mode(0o755));
    }
    let mut packs = Vec::new();
    if source.is_dir() {
        for entry in fs::read_dir(&source)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("tmp_pack_") {
                return Err(io::Error::other(format!(
                    "quarantine 留下暫存 pack {}",
                    entry.path().display()
                )));
            }
            if name.ends_with(".pack") {
                packs.push(entry.file_name());
            }
        }
    }
    for pack_name in packs {
        let pack_name = pack_name.to_string_lossy();
        let stem = pack_name.trim_end_matches(".pack");
        for suffix in [".pack", ".rev", ".idx"] {
            let from = source.join(format!("{stem}{suffix}"));
            if !from.exists() {
                if suffix == ".rev" {
                    continue;
                }
                return Err(io::Error::other(format!("缺少 {}", from.display())));
            }
            let to = destination.join(format!("{stem}{suffix}"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&from, fs::Permissions::from_mode(0o444))?;
            }
            fs::rename(&from, &to)?;
            sync_published_file(&to)?;
        }
    }
    sync_published_directory(&destination)?;
    Ok(())
}

/// fsync a published pack file. Unix opens the (0o444) file read-only; on Windows
/// `FlushFileBuffers` needs write access, so the handle must be opened for writing there.
/// Git for Windows writes packs with the read-only attribute, which refuses a write handle:
/// clear it for the fsync and restore it afterwards.
fn sync_published_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let original = fs::metadata(path)?.permissions();
        if original.readonly() {
            let mut writable = original.clone();
            #[allow(clippy::permissions_set_readonly_false)]
            writable.set_readonly(false);
            fs::set_permissions(path, writable)?;
        }
        let synced = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|file| file.sync_all());
        if original.readonly() {
            fs::set_permissions(path, original)?;
        }
        synced
    }
}

/// fsync the destination directory so the renames are durable. Windows cannot open a directory
/// through `File::open` (it needs `FILE_FLAG_BACKUP_SEMANTICS`, so the call fails with
/// "Access is denied") and has no directory fsync; NTFS journals the renames itself.
fn sync_published_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn attempt_key(job: &JobRef) -> String {
    format!("{}@{}", job.job, job.attempt)
}

pub(crate) fn record_import_rejected(paths: &RuntimePaths, launch: &LaunchRecord, detail: &str) {
    let path = Path::new(&paths.state_dir).join("daemon-doctor.json");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut entries = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
        .unwrap_or_default();
    let entry = DoctorEntry {
        kind: DoctorKind::ObjectImportRejected,
        claim: Some(launch.claim.clone()),
        job: Some(launch.job.clone()),
        detail: detail.to_owned(),
    };
    if !entries.contains(&entry) {
        entries.push(entry);
    }
    let _ = crate::envelope_io::write_doctor_entries(Path::new(&paths.state_dir), &entries);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::process::Command;
    use thala_domain::digest::Digest;
    use thala_domain::ids::{ClaimId, JobId, StageId};
    use thala_domain::job::{JobIsolation, LaunchKind, Shell};
    use thala_domain::persona::Persona;

    fn test_git() -> Command {
        let mut command = Command::new("git");
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_PREFIX",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "GIT_NAMESPACE",
            "GIT_CEILING_DIRECTORIES",
            "GIT_DISCOVERY_ACROSS_FILESYSTEM",
            "GIT_REPLACE_REF_BASE",
            "GIT_SEQUENCE_EDITOR",
            "GIT_EDITOR",
        ] {
            command.env_remove(key);
        }
        command.env("GIT_CONFIG_NOSYSTEM", "1").env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
        command
    }

    fn git(repo: &Path, args: &[&str]) -> std::process::Output {
        let output = test_git().arg("-C").arg(repo).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn init_repo(root: &Path) -> (PathBuf, CommitId) {
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "thala@example.invalid"]);
        git(root, &["config", "user.name", "thala"]);
        fs::write(root.join("README"), b"seed\n").unwrap();
        git(root, &["add", "README"]);
        git(root, &["commit", "-q", "-m", "seed"]);
        let head = String::from_utf8(git(root, &["rev-parse", "HEAD"]).stdout).unwrap();
        (
            root.join(".git").join("objects"),
            CommitId::from(head.trim()),
        )
    }

    fn seed_job(connection: &Connection) -> JobRef {
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{}', 'd-spec', 1);
                 INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                   VALUES ('wf-1', 'classify_children', 1, '{}');
                 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                    target_branch, spec_id, spec_version, workflow_identity,
                                    authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0,
                           3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);",
            )
            .unwrap();
        thala_store::write::mark_uid_processes_cleared(
            connection,
            &JobRef {
                job: JobId::from("job-1"),
                attempt: 1,
            },
        )
        .unwrap();
        JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        }
    }

    fn launch_for(job: JobRef, worktree: &Path, attempt: &Path, shared: &Path) -> LaunchRecord {
        let digest = Digest::of(&"import");
        let mut env = BTreeMap::new();
        env.insert(OBJECT_DIRECTORY.to_owned(), attempt.display().to_string());
        env.insert(
            ALTERNATE_DIRECTORIES.to_owned(),
            shared.display().to_string(),
        );
        LaunchRecord {
            format_version: 1,
            job,
            claim: ClaimId::from("claim-1"),
            stage: StageId::from("stage-1"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: thala_domain::authorization::AgentModel {
                harness: "codex".into(),
                model: "model-x".into(),
            },
            shell: Shell::Bash,
            shell_program: "/bin/sh".into(),
            stage_contract_digest: digest,
            input_manifest_digest: digest,
            skill_list_digest: digest,
            materialized_skills: Vec::new(),
            skill_mount: "/skills".into(),
            runtime_instance_id: "runtime".into(),
            nonce: "nonce".into(),
            isolation: JobIsolation::UidSeparated,
            worktree_path: Some(worktree.display().to_string()),
            job_home: "/home/job".into(),
            argv: Vec::new(),
            env,
            uid_gid: Some((39999, 39999)),
            timeout_secs: 30,
            launch_commit: None,
            worktrees_before: std::collections::BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        }
    }

    fn paths_for(root: &Path) -> RuntimePaths {
        let mut paths = crate::config::runtime_paths_from(root, root);
        paths.import_quarantine_root = root.join("quarantine").display().to_string();
        paths.state_dir = root.join("state").display().to_string();
        paths
    }

    fn commit_in_attempt(repo: &Path, worktree: &Path, attempt: &Path, shared: &Path, body: &str) {
        fs::create_dir_all(attempt).unwrap();
        fs::write(worktree.join("new.txt"), body.as_bytes()).unwrap();
        let output = test_git()
            .arg("-C")
            .arg(worktree)
            .env(OBJECT_DIRECTORY, attempt)
            .env(ALTERNATE_DIRECTORIES, shared)
            .args(["add", "new.txt"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output = test_git()
            .arg("-C")
            .arg(worktree)
            .env(OBJECT_DIRECTORY, attempt)
            .env(ALTERNATE_DIRECTORIES, shared)
            .args(["commit", "-q", "-m", "attempt"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let _ = repo;
    }

    fn doctor_has_rejection(paths: &RuntimePaths) -> bool {
        let path = Path::new(&paths.state_dir).join("daemon-doctor.json");
        fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::ObjectImportRejected)
            })
    }

    fn no_tmp_pack(shared: &Path) -> bool {
        let pack = shared.join("pack");
        if !pack.is_dir() {
            return true;
        }
        fs::read_dir(pack).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("tmp_pack_")
        })
    }

    #[test]
    fn s11_6_import_rejects_attempt_dir_alternates_symlink_and_unexpected_names() {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let (shared, launch_commit) = init_repo(&repo);
        let worktree = directory.path().join("work");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        let attempt = directory.path().join("attempt");
        fs::create_dir_all(attempt.join("info")).unwrap();
        let victim = directory.path().join("victim");
        fs::create_dir(&victim).unwrap();
        let secret = input_object(
            &repo,
            &victim,
            &shared,
            &["hash-object", "-w", "--stdin"],
            b"victim-private-canary",
        );
        let tree = input_object(
            &repo,
            &victim,
            &shared,
            &["mktree"],
            format!("100644 blob {secret}\tsecret.txt\n").as_bytes(),
        );
        fs::write(
            attempt.join("info/alternates"),
            victim.display().to_string(),
        )
        .unwrap();
        let forged = format!("tree {tree}\nparent {launch_commit}\nauthor Thala <test@example.invalid> 1 +0000\ncommitter Thala <test@example.invalid> 1 +0000\n\nforged attempt\n");
        let commit = input_object(
            &repo,
            &attempt,
            &shared,
            &[
                "hash-object",
                "--literally",
                "-t",
                "commit",
                "-w",
                "--stdin",
            ],
            forged.as_bytes(),
        );
        let output = test_git()
            .arg("-C")
            .arg(&worktree)
            .env(OBJECT_DIRECTORY, &attempt)
            .env(ALTERNATE_DIRECTORIES, &shared)
            .args(["update-ref", "HEAD", &commit])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let before = object_names(&shared);
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed_job(&connection);
        let mut launch = launch_for(job.clone(), &worktree, &attempt, &shared);
        launch.launch_commit = Some(launch_commit);
        let git_cli = GitCli::open(&repo).unwrap();
        let paths = paths_for(directory.path());
        let accepted = import_attempt(&connection, &git_cli, &paths, 30, &job, &launch).unwrap();
        assert!(!accepted);
        assert!(doctor_has_rejection(&paths));
        assert!(no_tmp_pack(&shared));
        assert_eq!(object_names(&shared), before);
        #[cfg(unix)]
        for variant in ["object-link", "fanout-link", "unexpected"] {
            fs::remove_dir_all(&attempt).unwrap();
            fs::create_dir(&attempt).unwrap();
            match variant {
                "object-link" => {
                    fs::create_dir(attempt.join("aa")).unwrap();
                    std::os::unix::fs::symlink(
                        victim.join(&secret[..2]).join(&secret[2..]),
                        attempt.join("aa").join("b".repeat(38)),
                    )
                    .unwrap();
                }
                "fanout-link" => std::os::unix::fs::symlink(&victim, attempt.join("aa")).unwrap(),
                _ => fs::write(attempt.join("unexpected"), b"reject").unwrap(),
            }
            assert!(
                !import_attempt(&connection, &git_cli, &paths, 30, &job, &launch).unwrap(),
                "{variant}"
            );
            assert_eq!(object_names(&shared), before);
        }
    }

    #[test]
    fn s11_6_harvest_import_rejects_corrupted_or_preplanted_object() {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let (shared, launch_commit) = init_repo(&repo);
        let worktree = directory.path().join("work");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        let attempt = directory.path().join("attempt");
        commit_in_attempt(&repo, &worktree, &attempt, &shared, "good\n");
        corrupt_loose_object(&attempt);
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed_job(&connection);
        let mut launch = launch_for(job.clone(), &worktree, &attempt, &shared);
        launch.launch_commit = Some(launch_commit);
        let git_cli = GitCli::open(&repo).unwrap();
        let paths = paths_for(directory.path());
        let accepted = import_attempt(&connection, &git_cli, &paths, 30, &job, &launch).unwrap();
        assert!(!accepted, "referenced corrupt object must be rejected");
        assert!(doctor_has_rejection(&paths));
        assert!(no_tmp_pack(&shared));
    }

    #[test]
    fn s11_6_import_of_new_commit_publishes_pack_without_tmp_garbage() {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let (shared, launch_commit) = init_repo(&repo);
        let worktree = directory.path().join("work");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        let attempt = directory.path().join("attempt");
        commit_in_attempt(&repo, &worktree, &attempt, &shared, "published\n");
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed_job(&connection);
        let mut launch = launch_for(job.clone(), &worktree, &attempt, &shared);
        launch.launch_commit = Some(launch_commit.clone());
        let git_cli = GitCli::open(&repo).unwrap();
        let paths = paths_for(directory.path());
        assert!(import_attempt(&connection, &git_cli, &paths, 30, &job, &launch).unwrap());
        let head = git_cli.head_commit(&worktree).unwrap().unwrap();
        assert_ne!(head, launch_commit);
        assert!(no_tmp_pack(&shared));
    }

    // FIFO (mkfifo) exists only on Unix; the attempt-directory import is a UID-separated Linux
    // container mechanism (docs/m4-spec.md §8.5, F-ISO17 platform "Linux root、容器").
    #[cfg(unix)]
    #[test]
    fn s11_6_import_fifo_bounded_by_timeout_and_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let (shared, launch_commit) = init_repo(&repo);
        let worktree = directory.path().join("work");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        let attempt = directory.path().join("attempt");
        fs::create_dir_all(attempt.join("pack")).unwrap();
        let fifo = attempt
            .join("pack")
            .join("pack-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.pack");
        let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success(), "mkfifo must create the planted pack");
        let connection = thala_store::connection::open_in_memory().unwrap();
        let job = seed_job(&connection);
        let mut launch = launch_for(job.clone(), &worktree, &attempt, &shared);
        launch.launch_commit = Some(launch_commit.clone());
        let git_cli = GitCli::open(&repo).unwrap();
        let paths = paths_for(directory.path());
        let lstat_timeout = Duration::from_secs(600);
        let diagnostic_path = Path::new(&paths.state_dir).join("daemon-doctor.json");
        let lstat_root = directory.path().to_path_buf();
        let lstat_repo = repo.clone();
        let lstat_worktree = worktree.clone();
        let lstat_attempt = attempt.clone();
        let lstat_shared = shared.clone();
        let lstat_launch_commit = launch_commit.clone();
        let (finished, outcome) = std::sync::mpsc::channel();
        let import = std::thread::spawn(move || {
            let connection = thala_store::connection::open_in_memory().unwrap();
            let job = seed_job(&connection);
            let mut launch =
                launch_for(job.clone(), &lstat_worktree, &lstat_attempt, &lstat_shared);
            launch.launch_commit = Some(lstat_launch_commit);
            let git_cli = GitCli::open(&lstat_repo).unwrap();
            let paths = paths_for(&lstat_root);
            let accepted = import_attempt(
                &connection,
                &git_cli,
                &paths,
                lstat_timeout.as_secs(),
                &job,
                &launch,
            );
            finished.send(accepted).unwrap();
        });
        let accepted = match outcome.recv_timeout(Duration::from_secs(60)) {
            Ok(accepted) => {
                import.join().unwrap();
                accepted.unwrap()
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
                "lstat path waited for the configured timeout instead of rejecting immediately"
            ),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                import.join().unwrap();
                panic!("lstat import worker exited without returning a result")
            }
        };
        assert!(!accepted, "a fifo pack must be rejected");
        assert!(doctor_has_rejection(&paths));
        // Correct validation rejects the FIFO before any Git command reads it. If that check
        // regresses, the 600 s import timeout would wait on the FIFO; the 60 s watchdog bounds
        // the test without making a loaded host's scheduling delay the rejection oracle.
        let diagnostic = fs::read_to_string(diagnostic_path).unwrap();
        assert!(
            diagnostic.contains("不是一般檔")
                && diagnostic.contains(&fifo.to_string_lossy().to_string()),
            "the FIFO must be rejected by lstat, not by command timeout: {diagnostic}"
        );
        // Independently exercise the deadline layer with a referenced FIFO, bypassing only lstat.
        fs::remove_dir_all(&attempt).unwrap();
        commit_in_attempt(&repo, &worktree, &attempt, &shared, "fifo timeout\n");
        let blob = test_git()
            .arg("-C")
            .arg(&worktree)
            .env(OBJECT_DIRECTORY, &attempt)
            .env(ALTERNATE_DIRECTORIES, &shared)
            .args(["rev-parse", "HEAD:new.txt"])
            .output()
            .unwrap();
        assert!(blob.status.success());
        let blob = String::from_utf8(blob.stdout).unwrap();
        let blob = blob.trim();
        let object = attempt.join(&blob[..2]).join(&blob[2..]);
        fs::remove_file(&object).unwrap();
        assert!(Command::new("mkfifo")
            .arg(&object)
            .status()
            .unwrap()
            .success());
        let (finished, outcome) = std::sync::mpsc::channel();
        let diagnostic_path = Path::new(&paths.state_dir).join("daemon-doctor.json");
        let configured_timeout = Duration::from_secs(1);
        let import = std::thread::spawn(move || {
            // The lstat bypass is thread-local: it cannot leak to other tests, even on panic.
            test_skip_attempt_lstat(true);
            // Both instants are stamped in the import thread itself, so neither the observer's
            // scheduling nor the time a short-lived Git child is visible in /proc can affect
            // the measurement.
            let import_started = std::time::Instant::now();
            let imported = import_attempt(
                &connection,
                &git_cli,
                &paths,
                configured_timeout.as_secs(),
                &job,
                &launch,
            );
            let finished_at = std::time::Instant::now();
            test_skip_attempt_lstat(false);
            finished
                .send((imported, import_started, finished_at))
                .unwrap();
        });
        // The 30-second watchdog only bounds a regressed import that never applies a deadline.
        let result = outcome.recv_timeout(Duration::from_secs(30));
        if result.is_err() {
            // Unblock a regressed reader before joining; no detached blocked Git child leaks.
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                let _ = fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&object);
            }
        }
        import.join().unwrap();
        let (imported, import_started, finished_at) =
            result.expect("FIFO import did not finish before watchdog");
        assert!(!imported.unwrap());
        // Derived bound, equal to the original absolute 4 s for the configured 1 s:
        // configured timeout x 3 + 1 s. It covers the whole import (the fast pre-pack Git
        // commands, the configured pipeline deadline, kill/reap and the doctor write), so an
        // implementation that ignores the configured 1 s (for example a fixed 10 s or 12 s
        // deadline) cannot finish inside it under any scheduling.
        let allowed = configured_timeout * 3 + Duration::from_secs(1);
        let elapsed = finished_at.saturating_duration_since(import_started);
        assert!(
            elapsed <= allowed,
            "FIFO escaped the configured {configured_timeout:?} import deadline: {elapsed:?} > {allowed:?}"
        );
        // The product's own record of the deadline it applied must be the configured one, and
        // the reason must be the deadline (not an unrelated Git failure): this also proves
        // pack-objects reached the FIFO and stayed blocked on it until the deadline.
        let diagnostic = fs::read_to_string(diagnostic_path).unwrap();
        assert!(
            diagnostic.contains("pack-objects | index-pack: timed out after 1000 ms"),
            "FIFO rejection must be the configured 1000 ms command timeout: {diagnostic}"
        );
        assert!(no_tmp_pack(&shared));
    }

    fn input_object(
        repo: &Path,
        attempt: &Path,
        shared: &Path,
        args: &[&str],
        input: &[u8],
    ) -> String {
        use std::io::Write;
        let mut child = test_git()
            .arg("-C")
            .arg(repo)
            .env(OBJECT_DIRECTORY, attempt)
            .env(ALTERNATE_DIRECTORIES, shared)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", repo.join("absent-config"))
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn corrupt_loose_object(attempt: &Path) -> bool {
        for entry in fs::read_dir(attempt).unwrap() {
            let entry = entry.unwrap();
            if !entry.file_type().unwrap().is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name.len() != 2 {
                continue;
            }
            for object in fs::read_dir(entry.path()).unwrap() {
                let object = object.unwrap();
                if object.file_type().unwrap().is_file() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let mut permissions = fs::metadata(object.path()).unwrap().permissions();
                        permissions.set_mode(0o644);
                        fs::set_permissions(object.path(), permissions).unwrap();
                    }
                    // Git writes loose objects read-only; Windows refuses to overwrite them.
                    #[cfg(windows)]
                    {
                        let mut permissions = fs::metadata(object.path()).unwrap().permissions();
                        #[allow(clippy::permissions_set_readonly_false)]
                        permissions.set_readonly(false);
                        fs::set_permissions(object.path(), permissions).unwrap();
                    }
                    fs::write(object.path(), b"not-a-git-object").unwrap();
                    return true;
                }
            }
        }
        false
    }

    fn object_names(root: &Path) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    names.insert(path.display().to_string());
                }
            }
        }
        names
    }

    #[test]
    fn s11_6_job_cannot_write_shared_objects_and_commits_land_in_attempt_dir() {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let (shared, _) = init_repo(&repo);
        let before = object_names(&shared);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fn lock(path: &Path) {
                let metadata = fs::symlink_metadata(path).unwrap();
                if metadata.is_dir() {
                    for entry in fs::read_dir(path).unwrap() {
                        lock(&entry.unwrap().path());
                    }
                    fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
                } else {
                    fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
                }
            }
            lock(&shared);
            let planted = shared.join("denied-write");
            assert_eq!(
                fs::write(&planted, b"x").unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        let worktree = directory.path().join("work");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        let attempt = directory.path().join("attempt");
        commit_in_attempt(&repo, &worktree, &attempt, &shared, "isolated\n");
        assert_eq!(object_names(&shared), before);
        let loose = fs::read_dir(&attempt).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .chars()
                .all(|character| character.is_ascii_hexdigit())
        });
        assert!(
            loose,
            "the new commit's objects must land in the attempt directory"
        );
    }
}
