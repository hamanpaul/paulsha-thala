use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use thala_domain::digest::Digest;
use thala_domain::ids::CommitId;
use thala_domain::job::{Job, JobIsolation, JobState};
use thala_domain::next_step::Diagnostic;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};
use thala_git::cli::{GitCli, GitCliError};
use thala_store::connection::StoreError;
use thala_store::write::{append_worktree_event, insert_worktree_intent, record_launch_refusals};

const MAX_CONSECUTIVE_ADD_FAILURES: u8 = 3;
const WORKTREE_ADD_TIMEOUT: Duration = Duration::from_secs(600);
static ADD_FAILURES: OnceLock<Mutex<BTreeMap<String, u8>>> = OnceLock::new();
static ISOLATION_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Create or recover a job's detached worktree, register it, and write its checkout baseline.
///
/// A returned `None` means no baseline is required, or a fail-closed diagnostic was recorded.
/// The caller must not launch when this function added a diagnostic or doctor entry.
// These are existing domain/configuration inputs and output sinks; introducing a new public
// request/result type is outside the package's frozen type surface.
#[allow(clippy::too_many_arguments)]
pub fn ensure_worktree_created(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    job: &Job,
    intent: &WorktreeIntent,
    checkout: &CommitId,
    isolation: JobIsolation,
    diagnostics: &mut Vec<Diagnostic>,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<Option<Digest>> {
    if job.r#ref != intent.job || job.claim != intent.claim {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "worktree intent does not match its job",
        ));
    }
    if job.state != JobState::Ready || !job.current {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "worktree creation requires a current Ready job",
        ));
    }

    let (canonical_root, target) =
        canonical_managed_target(Path::new(&config.paths.worktree_root), &intent.path)?;
    let existing = load_worktree_record(connection, intent)?;
    let git = GitCli::open(PathBuf::from(&config.repo_dir)).map_err(git_io)?;
    if existing.is_none() {
        let registered = matching_git_worktree(&git, &target)?;
        let target_is_directory = match fs::symlink_metadata(&target) {
            Ok(metadata) => metadata.is_dir() && !metadata.file_type().is_symlink(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        if registered.is_some() || target_is_directory {
            let mut detail =
                "worktree target already exists without an intent for this job attempt".to_owned();
            if target_is_directory {
                if let Err(error) = isolate_partial_directory(
                    Path::new(&config.paths.isolation_root),
                    &target,
                    &intent.id.0,
                ) {
                    detail.push_str(&format!("; collision isolation failed: {error}"));
                }
            }
            report_worktree_problem(connection, job, intent, &detail, diagnostics, doctor)?;
            return Ok(None);
        }
    }

    let job_owner = match owner_for_job(config, job, isolation) {
        Ok(owner) => owner,
        Err(detail) => {
            diagnostics.push(Diagnostic::ResourcePolicy(format!(
                "UID 分離 worktree 建立失敗：{detail}"
            )));
            doctor.push(DoctorEntry {
                kind: DoctorKind::UidSeparationUnavailable,
                claim: Some(intent.claim.clone()),
                job: Some(intent.job.clone()),
                detail,
            });
            record_launch_refusals(connection, &job.r#ref, &[]).map_err(store_io)?;
            return Ok(None);
        }
    };

    let (record, inserted_intent) = if let Some(existing) = existing {
        if existing.is_deleted() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "deleted worktree intent cannot be reused",
            ));
        }
        (existing.clone(), false)
    } else {
        let seq = insert_worktree_intent(connection, intent).map_err(store_io)?;
        (
            WorktreeRecord {
                intent: intent.clone(),
                events: vec![(seq, WorktreeEvent::Intended)],
            },
            true,
        )
    };
    if inserted_intent {
        crate::crash_point::crash_point(crate::crash_point::CrashPoint::WorktreeAfterIntent);
    }

    let (checkout_argument, expected_checkout) = checkout_for_intent(&git, intent, checkout)?;
    let listed = matching_git_worktree(&git, &target)?;
    let already_created = record.is_created();

    let git_record = if already_created {
        let Some(record) = listed else {
            report_worktree_problem(
                connection,
                job,
                intent,
                "Created worktree is missing, locked, incomplete, or does not match its detached checkout",
                diagnostics,
                doctor,
            )?;
            return Ok(None);
        };
        match report_incomplete_worktree(
            &git,
            connection,
            job,
            intent,
            &target,
            &record,
            &expected_checkout,
            "Created worktree is missing, locked, incomplete, or does not match its detached checkout",
            diagnostics,
            doctor,
        )? {
            Some(record) => record,
            None => return Ok(None),
        }
    } else if let Some(record) = listed {
        match report_incomplete_worktree(
            &git,
            connection,
            job,
            intent,
            &target,
            &record,
            &expected_checkout,
            "existing Git worktree is locked, incomplete, or does not match the intended detached checkout",
            diagnostics,
            doctor,
        )? {
            Some(record) => {
                clear_add_failures(&intent.id.0);
                record
            }
            None => return Ok(None),
        }
    } else {
        if add_failure_count(&intent.id.0) >= MAX_CONSECUTIVE_ADD_FAILURES {
            report_worktree_problem(
                connection,
                job,
                intent,
                "stopped retrying after three consecutive worktree add failures",
                diagnostics,
                doctor,
            )?;
            return Ok(None);
        }
        prepare_target_parent(&canonical_root, &target)?;
        let target_argument = git_argument_path(&target)?;
        let checkout_argument = checkout_argument.to_string();
        match git.run_with_timeout(
            [
                "worktree",
                "add",
                "--detach",
                target_argument.as_str(),
                checkout_argument.as_str(),
            ],
            WORKTREE_ADD_TIMEOUT,
        ) {
            Ok(_) => {
                crate::crash_point::crash_point(crate::crash_point::CrashPoint::WorktreeAfterAdd);
                clear_add_failures(&intent.id.0);
                match matching_git_worktree(&git, &target)? {
                    Some(record) => match report_incomplete_worktree(
                        &git,
                        connection,
                        job,
                        intent,
                        &target,
                        &record,
                        &expected_checkout,
                        "git worktree add returned but the detached checkout is not complete",
                        diagnostics,
                        doctor,
                    )? {
                        Some(record) => record,
                        None => return Ok(None),
                    },
                    None => {
                        report_worktree_problem(
                            connection,
                            job,
                            intent,
                            "git worktree add returned but the detached checkout is not complete",
                            diagnostics,
                            doctor,
                        )?;
                        return Ok(None);
                    }
                }
            }
            Err(error) => {
                let mut detail = error.to_string();
                if let Err(isolation_error) = isolate_partial_directory(
                    Path::new(&config.paths.isolation_root),
                    &target,
                    &intent.id.0,
                ) {
                    detail.push_str(&format!(
                        "; partial directory isolation failed: {isolation_error}"
                    ));
                }
                note_add_failure(&intent.id.0);
                report_worktree_problem(connection, job, intent, &detail, diagnostics, doctor)?;
                return Ok(None);
            }
        }
    };

    if let Some((uid, gid)) = job_owner {
        if let Err(detail) = set_uid_separated_ownership(config, &target, &git_record, uid, gid) {
            diagnostics.push(Diagnostic::ResourcePolicy(format!(
                "UID 分離 worktree 建立失敗：{detail}"
            )));
            doctor.push(DoctorEntry {
                kind: DoctorKind::UidSeparationUnavailable,
                claim: Some(intent.claim.clone()),
                job: Some(intent.job.clone()),
                detail,
            });
            record_launch_refusals(connection, &job.r#ref, &[]).map_err(store_io)?;
            return Ok(None);
        }
    }

    if !already_created {
        append_worktree_event(connection, &intent.id, &WorktreeEvent::Created).map_err(store_io)?;
    }

    if job.input.expected_build.is_none() {
        return Ok(None);
    }
    let baseline = match git.tracked_file_baseline(&target) {
        Ok(baseline) => baseline,
        Err(error) => {
            let detail = if error.to_string().contains("gitlink") {
                "tracked tree 含 gitlink，M3 不支援（m3-wp5-r1-rulings (a)）".to_owned()
            } else {
                format!("checkout baseline unavailable: {error}")
            };
            diagnostics.push(Diagnostic::ResourcePolicy(format!(
                "worktree baseline 建立失敗：{detail}"
            )));
            doctor.push(DoctorEntry {
                kind: DoctorKind::WorktreeAddFailed,
                claim: Some(intent.claim.clone()),
                job: Some(intent.job.clone()),
                detail,
            });
            record_launch_refusals(connection, &job.r#ref, &[]).map_err(store_io)?;
            return Ok(None);
        }
    };
    let baseline_bytes = serde_json::to_vec(&baseline).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cannot serialize checkout baseline: {error}"),
        )
    })?;
    let digest = thala_git::worktree::raw_bytes_digest(&baseline_bytes);
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", intent.job.job, intent.job.attempt));
    write_baseline_atomic(
        &runtime_dir.join("baseline.json"),
        &baseline,
        config.core_uid,
    )?;
    Ok(Some(digest))
}

fn report_worktree_problem(
    connection: &Connection,
    job: &Job,
    intent: &WorktreeIntent,
    detail: &str,
    diagnostics: &mut Vec<Diagnostic>,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    diagnostics.push(Diagnostic::ResourcePolicy(format!(
        "worktree 建立失敗：{detail}"
    )));
    doctor.push(DoctorEntry {
        kind: DoctorKind::WorktreeAddFailed,
        claim: Some(intent.claim.clone()),
        job: Some(intent.job.clone()),
        detail: detail.to_owned(),
    });
    record_launch_refusals(connection, &job.r#ref, &[]).map_err(store_io)
}

fn load_worktree_record(
    connection: &Connection,
    intent: &WorktreeIntent,
) -> io::Result<Option<WorktreeRecord>> {
    let stored = connection
        .query_row(
            "SELECT job_id, attempt, claim_id, path, branch, temp_ref
             FROM worktrees WHERE worktree_id = ?1",
            [intent.id.0.as_str()],
            |row| {
                Ok(WorktreeIntent {
                    id: intent.id.clone(),
                    job: thala_domain::job::JobRef {
                        job: thala_domain::ids::JobId::from(row.get::<_, String>(0)?),
                        attempt: row.get(1)?,
                    },
                    claim: thala_domain::ids::ClaimId::from(row.get::<_, String>(2)?),
                    path: row.get(3)?,
                    branch: row
                        .get::<_, Option<String>>(4)?
                        .map(thala_domain::ids::BranchName::from),
                    temp_ref: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(sql_io)?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    if stored != *intent {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stored worktree intent differs from requested intent",
        ));
    }
    let mut record = WorktreeRecord {
        intent: stored,
        events: Vec::new(),
    };
    let mut statement = connection
        .prepare(
            "SELECT seq, kind, detail_json FROM worktree_events
             WHERE worktree_id = ?1 ORDER BY seq",
        )
        .map_err(sql_io)?;
    let rows = statement
        .query_map([intent.id.0.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(sql_io)?;
    for row in rows {
        let (seq, kind, detail) = row.map_err(sql_io)?;
        let event = match kind.as_str() {
            "intended" => WorktreeEvent::Intended,
            "created" => WorktreeEvent::Created,
            "deleted" => WorktreeEvent::Deleted,
            "cleanup_failed" => {
                let value: serde_json::Value = serde_json::from_str(&detail)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                let reason = value
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "cleanup_failed worktree event has no reason",
                        )
                    })?;
                WorktreeEvent::CleanupFailed {
                    reason: reason.to_owned(),
                }
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown worktree event: {kind}"),
                ));
            }
        };
        record = record
            .apply(
                thala_domain::ids::Seq(
                    u64::try_from(seq)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
                ),
                event,
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    }
    if !record
        .events
        .iter()
        .any(|(_, event)| matches!(event, WorktreeEvent::Intended))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stored worktree has no Intended event",
        ));
    }
    Ok(Some(record))
}

fn canonical_managed_target(root: &Path, requested: &str) -> io::Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(root)?;
    let canonical_root = root.canonicalize()?;
    let requested = PathBuf::from(requested);
    let candidate = if requested.is_absolute() {
        requested
    } else if requested.starts_with(root) {
        // `worktree_intent_for` stores `<root>/<claim>/<job>/<attempt>` already.
        // Resolve it from the daemon working directory instead of prefixing root twice.
        requested
    } else {
        root.join(requested)
    };
    if candidate
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree path must stay below the configured worktree root",
        ));
    }
    let target = canonicalize_allow_missing(&candidate)?;
    if !path_is_within(&target, &canonical_root) || paths_equal(&target, &canonical_root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree path resolves outside or equals the configured worktree root",
        ));
    }
    if fs::symlink_metadata(&candidate).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree path is a symbolic link",
        ));
    }
    Ok((canonical_root, target))
}

fn canonicalize_allow_missing(path: &Path) -> io::Result<PathBuf> {
    let mut current = path;
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(current) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = current.file_name().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("cannot canonicalize worktree path: {}", path.display()),
                    )
                })?;
                missing.push(name.to_owned());
                current = current.parent().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("cannot canonicalize worktree path: {}", path.display()),
                    )
                })?;
            }
            Err(error) => return Err(error),
        }
    }
    let mut canonical = current.canonicalize()?;
    for component in missing.iter().rev() {
        canonical.push(component);
    }
    Ok(canonical)
}

fn git_argument_path(path: &Path) -> io::Result<String> {
    #[cfg(windows)]
    let path = crate::config::canonical_windows_path_for_display(path)?;
    #[cfg(not(windows))]
    let path = path.to_path_buf();
    Ok(path.to_string_lossy().replace('\\', "/"))
}

fn prepare_target_parent(root: &Path, target: &Path) -> io::Result<()> {
    let relative = strip_worktree_root_prefix(target, root).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree target escaped its root",
        )
    })?;
    let component_count = relative.components().count();
    let mut current = root.to_path_buf();
    for component in relative
        .components()
        .take(component_count.saturating_sub(1))
    {
        let Component::Normal(component) = component else {
            continue;
        };
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "worktree parent contains a symbolic link",
                ));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("worktree parent is not a directory: {}", current.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&current)?,
            Err(error) => return Err(error),
        }
        let canonical = current.canonicalize()?;
        if !path_is_within(&canonical, root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "worktree parent resolves outside the configured worktree root",
            ));
        }
    }
    Ok(())
}

fn strip_worktree_root_prefix(path: &Path, root: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let path = crate::config::canonical_windows_path_for_display(path).ok()?;
        let root = crate::config::canonical_windows_path_for_display(root).ok()?;
        let mut path_components = path.components();
        for root_component in root.components() {
            let path_component = path_components.next()?;
            if !path_component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&root_component.as_os_str().to_string_lossy())
            {
                return None;
            }
        }
        let mut relative = PathBuf::new();
        for component in path_components {
            relative.push(component.as_os_str());
        }
        Some(relative)
    }
    #[cfg(not(windows))]
    {
        path.strip_prefix(root).ok().map(Path::to_path_buf)
    }
}

fn matching_git_worktree(
    git: &GitCli,
    target: &Path,
) -> io::Result<Option<thala_git::worktree::GitWorktreeRecord>> {
    for record in git.worktree_list().map_err(git_io)? {
        if worktree_path_matches(&record.path, target) {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn report_incomplete_worktree(
    git: &GitCli,
    connection: &Connection,
    job: &Job,
    intent: &WorktreeIntent,
    target: &Path,
    record: &thala_git::worktree::GitWorktreeRecord,
    checkout: &CommitId,
    incomplete_detail: &str,
    diagnostics: &mut Vec<Diagnostic>,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<Option<thala_git::worktree::GitWorktreeRecord>> {
    match worktree_checkout_complete(git, target, record, checkout) {
        Ok(true) => Ok(Some(record.clone())),
        Ok(false) => {
            report_worktree_problem(
                connection,
                job,
                intent,
                &format!("{incomplete_detail}: {}", target.display()),
                diagnostics,
                doctor,
            )?;
            Ok(None)
        }
        Err(error) => {
            report_worktree_problem(
                connection,
                job,
                intent,
                &format!(
                    "{incomplete_detail}: {} (git checkout verification: {error})",
                    target.display()
                ),
                diagnostics,
                doctor,
            )?;
            Ok(None)
        }
    }
}

/// Match Git's rendered path to a filesystem path using the daemon's canonical path contract.
pub fn worktree_path_matches(git_path: &str, target: &Path) -> bool {
    crate::config::canonical_paths_match(Path::new(git_path), target)
}

fn worktree_record_matches(
    record: &thala_git::worktree::GitWorktreeRecord,
    checkout: &CommitId,
) -> bool {
    record.head.as_ref() == Some(checkout)
        && record.detached
        && !record.locked
        && !record.prunable
        && record.branch.is_none()
}

fn worktree_checkout_complete(
    git: &GitCli,
    worktree: &Path,
    record: &thala_git::worktree::GitWorktreeRecord,
    checkout: &CommitId,
) -> Result<bool, GitCliError> {
    if !worktree_record_matches(record, checkout) {
        return Ok(false);
    }
    let admin = worktree_admin_dir(worktree)
        .map_err(|error| GitCliError::Parse(format!("invalid worktree Git directory: {error}")))?;
    let index = admin.join("index");
    match fs::symlink_metadata(&index) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(GitCliError::Parse(error.to_string())),
    }
    match fs::symlink_metadata(admin.join("index.lock")) {
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(GitCliError::Parse(error.to_string())),
    }

    let index_tree =
        git.run_with_timeout_in_worktree(worktree, ["write-tree"], WORKTREE_ADD_TIMEOUT)?;
    let index_tree = std::str::from_utf8(&index_tree.stdout)
        .map_err(|error| GitCliError::Parse(format!("index tree is not UTF-8: {error}")))?
        .trim();
    let Some(head_tree) = git.head_tree(worktree)? else {
        return Ok(false);
    };
    if index_tree != head_tree.as_ref() {
        return Ok(false);
    }

    let symlinks = git.run_with_timeout_in_worktree(
        worktree,
        ["config", "--bool", "--default=true", "core.symlinks"],
        WORKTREE_ADD_TIMEOUT,
    )?;
    let symlinks_enabled = std::str::from_utf8(&symlinks.stdout)
        .map_err(|error| GitCliError::Parse(format!("core.symlinks is not UTF-8: {error}")))?
        .trim()
        .parse::<bool>()
        .map_err(|error| GitCliError::Parse(format!("core.symlinks is not boolean: {error}")))?;

    let tracked = git.run_with_timeout_in_worktree(
        worktree,
        ["ls-files", "--stage", "-z"],
        WORKTREE_ADD_TIMEOUT,
    )?;
    for entry in tracked
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
            return Err(GitCliError::Parse(
                "ls-files --stage record has no path separator".into(),
            ));
        };
        let header = std::str::from_utf8(&entry[..tab])
            .map_err(|error| GitCliError::Parse(format!("index metadata is not UTF-8: {error}")))?;
        let mut fields = header.split_ascii_whitespace();
        let mode = fields.next().unwrap_or_default();
        let object = fields
            .next()
            .ok_or_else(|| GitCliError::Parse("ls-files --stage record has no object id".into()))?;
        let stage = fields
            .next()
            .and_then(|stage| stage.parse::<u8>().ok())
            .ok_or_else(|| GitCliError::Parse("ls-files returned an invalid stage".into()))?;
        if stage != 0 {
            return Ok(false);
        }
        if mode == "160000" {
            continue;
        }
        if !matches!(mode, "100644" | "100755" | "120000") {
            return Ok(false);
        }
        let path = std::str::from_utf8(&entry[tab + 1..])
            .map_err(|error| GitCliError::Parse(format!("tracked path is not UTF-8: {error}")))?;
        let relative = Path::new(path);
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
        {
            return Ok(false);
        }
        let full_path = worktree.join(relative);
        let metadata = match fs::symlink_metadata(&full_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(GitCliError::Parse(error.to_string())),
        };
        if mode == "120000" {
            if symlinks_enabled {
                if !metadata.file_type().is_symlink() {
                    return Ok(false);
                }
            } else {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Ok(false);
                }
                let blob = git.run_with_timeout_in_worktree(
                    worktree,
                    ["cat-file", "blob", object],
                    WORKTREE_ADD_TIMEOUT,
                )?;
                if fs::read(&full_path).map_err(|error| GitCliError::Parse(error.to_string()))?
                    != blob.stdout
                {
                    return Ok(false);
                }
            }
        } else if !metadata.is_file() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn checkout_for_intent(
    git: &GitCli,
    intent: &WorktreeIntent,
    checkout: &CommitId,
) -> io::Result<(CommitId, CommitId)> {
    let Some(temp_ref) = intent.temp_ref.as_deref() else {
        return Ok((checkout.clone(), checkout.clone()));
    };
    let commit = git
        .for_each_ref(temp_ref)
        .map_err(git_io)?
        .into_iter()
        .find_map(|(name, commit)| (name == temp_ref).then_some(commit))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("ShipCandidate temporary ref is missing: {temp_ref}"),
            )
        })?;
    // GitCli's checkout parameter is a CommitId wrapper around an argv string. Passing the
    // verified full ref here preserves the §10.1 ShipCandidate `--detach <temp_ref>` contract.
    Ok((CommitId::from(temp_ref), commit))
}

fn write_baseline_atomic<T: serde::Serialize>(
    path: &Path,
    baseline: &T,
    core_uid: Option<(u32, u32)>,
) -> io::Result<()> {
    #[cfg(not(unix))]
    let _ = core_uid;
    #[cfg(unix)]
    if let Some((_, core_gid)) = core_uid {
        if crate::platform::unix::is_root() {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};

            let parent = path.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "baseline path has no parent")
            })?;
            let metadata = fs::symlink_metadata(parent)?;
            if metadata.file_type().is_symlink()
                || !metadata.is_dir()
                || metadata.uid() != 0
                || metadata.gid() != core_gid
                || metadata.permissions().mode() & 0o777 != 0o750
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "baseline runtime directory must be root:core mode 0750",
                ));
            }

            let temporary = crate::envelope_io::write_json_temporary(path, baseline)?;
            let result = (|| {
                crate::platform::unix::set_owner(&temporary, 0, core_gid)?;
                fs::set_permissions(&temporary, fs::Permissions::from_mode(0o640))?;
                File::open(&temporary)?.sync_all()?;
                crate::envelope_io::rename_json_temporary(&temporary, path)
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            return result;
        }
    }
    crate::envelope_io::write_json_atomic(path, baseline)
}

fn isolate_partial_directory(root: &Path, target: &Path, id: &str) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let safe_id = id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    let sequence = ISOLATION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let destination = root.join(format!(
        "worktree-add-failed-{safe_id}-{}-{sequence}",
        std::process::id()
    ));
    fs::rename(target, destination)?;
    Ok(())
}

fn add_failure_count(id: &str) -> u8 {
    ADD_FAILURES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(id)
        .copied()
        .unwrap_or_default()
}

fn note_add_failure(id: &str) {
    let mut failures = ADD_FAILURES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let count = failures.entry(id.to_owned()).or_default();
    *count = count.saturating_add(1).min(MAX_CONSECUTIVE_ADD_FAILURES);
}

fn clear_add_failures(id: &str) {
    if let Some(failures) = ADD_FAILURES.get() {
        failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let normalize = |path: &Path| {
            path.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        let path = normalize(path);
        let root = normalize(root);
        path == root
            || path
                .strip_prefix(&root)
                .is_some_and(|tail| tail.starts_with('\\'))
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .replace('/', "\\")
            .eq_ignore_ascii_case(&right.to_string_lossy().replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn owner_for_job(
    config: &crate::config::DaemonConfig,
    job: &Job,
    isolation: JobIsolation,
) -> Result<Option<(u32, u32)>, String> {
    if isolation == JobIsolation::SameUidOptIn {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        if !crate::platform::unix::is_root() {
            return Err("UID-separated worktree creation requires root".into());
        }
        let (uid, gid) = config
            .persona_uids
            .get(&job.persona)
            .copied()
            .ok_or_else(|| format!("no job UID is configured for {:?}", job.persona))?;
        let (core_uid, _) = config
            .core_uid
            .ok_or_else(|| "no Core UID is configured".to_owned())?;
        if uid == core_uid {
            return Err("job UID equals the Core UID".into());
        }
        Ok(Some((uid, gid)))
    }
    #[cfg(windows)]
    {
        let _ = (config, job);
        Err("UID-separated worktree ownership is supported only on Unix".into())
    }
}

#[cfg(unix)]
fn set_uid_separated_ownership(
    config: &crate::config::DaemonConfig,
    worktree: &Path,
    record: &thala_git::worktree::GitWorktreeRecord,
    job_uid: u32,
    job_gid: u32,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    if !crate::platform::unix::is_root() {
        return Err("UID-separated worktree ownership requires root".into());
    }
    let (core_uid, core_gid) = config
        .core_uid
        .ok_or_else(|| "no Core UID is configured".to_owned())?;
    let common_git_dir =
        common_git_dir(Path::new(&config.repo_dir)).map_err(|error| error.to_string())?;
    let common_worktrees = common_git_dir.join("worktrees");
    let admin = worktree_admin_dir(worktree).map_err(|error| error.to_string())?;
    let canonical_admin = admin.canonicalize().map_err(|error| error.to_string())?;
    let canonical_common_worktrees = common_worktrees
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if canonical_admin.parent() != Some(canonical_common_worktrees.as_path()) {
        return Err(
            "worktree private Git directory is outside the shared worktrees directory".into(),
        );
    }
    if !crate::config::canonical_paths_match(Path::new(&record.path), worktree) {
        return Err("Git worktree path changed before UID ownership setup".into());
    }

    crate::platform::unix::set_owner(&common_worktrees, core_uid, core_gid)
        .map_err(|error| error.to_string())?;
    fs::set_permissions(&common_worktrees, fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    chown_tree(&admin, job_uid, job_gid).map_err(|error| error.to_string())?;
    chown_tree(worktree, job_uid, job_gid).map_err(|error| error.to_string())?;

    for name in ["refs", "hooks", "info", "logs"] {
        let path = common_git_dir.join(name);
        if path.exists() {
            set_tree_owner_mode(&path, core_uid, core_gid, 0o755, 0o644)
                .map_err(|error| error.to_string())?;
        }
    }
    for name in ["config", "packed-refs"] {
        let path = common_git_dir.join(name);
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if !metadata.file_type().is_symlink() {
                crate::platform::unix::set_owner(&path, core_uid, core_gid)
                    .map_err(|error| error.to_string())?;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn set_uid_separated_ownership(
    _config: &crate::config::DaemonConfig,
    _worktree: &Path,
    _record: &thala_git::worktree::GitWorktreeRecord,
    _job_uid: u32,
    _job_gid: u32,
) -> Result<(), String> {
    Err("UID-separated worktree ownership is supported only on Unix".into())
}

#[cfg(unix)]
fn set_tree_owner_mode(
    path: &Path,
    uid: u32,
    gid: u32,
    directory_mode: u32,
    file_mode: u32,
) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    crate::platform::unix::set_owner(path, uid, gid)?;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if metadata.is_dir() {
            directory_mode
        } else {
            file_mode
        }),
    )?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            match set_tree_owner_mode(&entry.path(), uid, gid, directory_mode, file_mode) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn chown_tree(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    crate::platform::unix::set_owner(path, uid, gid)?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            match chown_tree(&entry.path(), uid, gid) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn common_git_dir(repo: &Path) -> io::Result<PathBuf> {
    let dot_git = repo.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let contents = fs::read_to_string(&dot_git)?;
        let value = contents
            .trim()
            .strip_prefix("gitdir: ")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid .git pointer"))?;
        let path = PathBuf::from(value);
        if path.is_absolute() {
            path
        } else {
            repo.join(path)
        }
    };
    let git_dir = git_dir.canonicalize()?;
    let common_dir_file = git_dir.join("commondir");
    if !common_dir_file.exists() {
        return Ok(git_dir);
    }
    let common_dir = PathBuf::from(fs::read_to_string(common_dir_file)?.trim());
    let common_dir = if common_dir.is_absolute() {
        common_dir
    } else {
        git_dir.join(common_dir)
    };
    common_dir.canonicalize()
}

fn worktree_admin_dir(worktree: &Path) -> io::Result<PathBuf> {
    let contents = fs::read_to_string(worktree.join(".git"))?;
    let value = contents.trim().strip_prefix("gitdir: ").ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "invalid worktree .git pointer")
    })?;
    let path = PathBuf::from(value);
    Ok(if path.is_absolute() {
        path
    } else {
        worktree.join(path)
    })
}

fn git_io(error: GitCliError) -> io::Error {
    io::Error::other(error)
}

fn store_io(error: StoreError) -> io::Error {
    io::Error::other(error)
}

fn sql_io(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}
