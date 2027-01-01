use std::collections::{BTreeMap, BTreeSet};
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
use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeOutcome, WorktreeRecord};
use thala_git::cli::{GitCli, GitCliError};
use thala_store::connection::StoreError;
use thala_store::write::{append_worktree_event, insert_worktree_intent, record_launch_refusals};

pub(crate) const MAX_CONSECUTIVE_ADD_FAILURES: u8 = 3;
const WORKTREE_ADD_TIMEOUT: Duration = Duration::from_secs(600);
pub(crate) static ADD_FAILURES: OnceLock<Mutex<BTreeMap<String, u8>>> = OnceLock::new();
static ISOLATION_SEQUENCE: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "test-support")]
static REMOVE_FAILURE_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
#[cfg(feature = "test-support")]
static OBSERVATION_PAUSE: OnceLock<Mutex<Option<(PathBuf, PathBuf)>>> = OnceLock::new();

#[cfg(feature = "test-support")]
pub fn fail_next_worktree_remove_for_test(path: PathBuf) {
    *REMOVE_FAILURE_PATH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .expect("remove failure hook mutex poisoned") = Some(path);
}

#[cfg(feature = "test-support")]
pub fn arm_worktree_observation_pause_for_test(marker: PathBuf, release: PathBuf) {
    *OBSERVATION_PAUSE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .expect("observation pause hook mutex poisoned") = Some((marker, release));
}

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

    let scoped;
    let config = if config.repos.is_empty() {
        config
    } else {
        let repo: String = connection
            .query_row(
                "SELECT repo FROM claims WHERE claim_id = ?1",
                [job.claim.as_ref()],
                |row| row.get(0),
            )
            .map_err(sql_io)?;
        scoped = config.for_repo(&repo)?;
        scoped.as_ref()
    };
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

    // Local gate runners verify executed artifacts against the checkout even
    // without a candidate/expected build (M4 prod workloads, F-X0a).
    if job.input.expected_build.is_none()
        && job.agent_model != thala_domain::authorization::AgentModel::local_gate()
    {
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
    // §4.3 `checkout_baseline_digest` 為 `Vec<TrackedFileBaseline>` 的 Digest::of。WP6 消費端
    // （wrapper 與 gate_runner）讀回 baseline.json 後以同一公式重算比對，不得改用 raw bytes。
    let digest = Digest::of_slice(&baseline);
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

pub(crate) fn canonicalize_allow_missing(path: &Path) -> io::Result<PathBuf> {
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

pub(crate) fn add_failure_count(id: &str) -> u8 {
    ADD_FAILURES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(id)
        .copied()
        .unwrap_or_default()
}

pub(crate) fn note_add_failure(id: &str) {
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

/// Path text as an operator reads it. On Windows git prints `C:/x/y` and canonicalize returns the
/// verbatim `\\?\C:\x\y`; this drops the verbatim prefix and uses backslashes.
fn display_path_text(path: &str) -> String {
    #[cfg(windows)]
    {
        let stripped = path
            .strip_prefix(r"\\?\UNC\")
            .map(|tail| format!(r"\\{tail}"))
            .or_else(|| path.strip_prefix(r"\\?\").map(str::to_owned))
            .unwrap_or_else(|| path.to_owned());
        stripped.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

/// The text an unregistered-worktree observation stores: the display form with forward slashes,
/// the spelling the observation file has always used. Without the verbatim prefix the same path
/// reads `C:/...` here and in the test that names it.
fn observation_path_text(path: &Path) -> String {
    display_path_text(&path.to_string_lossy()).replace('\\', "/")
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
    if fs::symlink_metadata(&admin)
        .map_err(|error| error.to_string())?
        .file_type()
        .is_symlink()
        || fs::symlink_metadata(&common_worktrees)
            .map_err(|error| error.to_string())?
            .file_type()
            .is_symlink()
        || canonical_admin.parent() != Some(canonical_common_worktrees.as_path())
    {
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
    if (job_uid, job_gid) == (0, 0) {
        // Git rewrites HEAD/index through lock files under the harness umask (Copilot uses 077).
        // Explicit 0640 is group-read without group-write; `group` would make refs 0660.
        // Set this in the trusted common config, before handing the private admin dir to the job.
        GitCli::open(PathBuf::from(&config.repo_dir))
            .map_err(|error| error.to_string())?
            .run_with_timeout(
                ["config", "--local", "core.sharedRepository", "0640"],
                Duration::from_secs(10),
            )
            .map_err(|error| error.to_string())?;
        // Prepare Git's per-worktree ref namespaces while still trusted. Git may create a
        // directory without retaining inherited setgid under an explicit read-only shared mode.
        for relative in ["refs", "refs/worktree", "refs/bisect", "refs/rewritten"] {
            let path = admin.join(relative);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
                Ok(_) => return Err("private Git refs directory is not a real directory".into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&path).map_err(|error| error.to_string())?
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        crate::uid_lease::own_private_tree(&admin, job_uid, core_gid)
            .map_err(|error| error.to_string())?;
    } else {
        chown_tree(&admin, job_uid, job_gid).map_err(|error| error.to_string())?;
    }
    chown_tree(worktree, job_uid, job_gid).map_err(|error| error.to_string())?;

    if (job_uid, job_gid) == (0, 0) {
        // Core may create a ship commit after the preceding candidate gate. The common
        // object store is the approved read-only seed for every lease; reconcile new
        // objects to layout's 0755/0444 contract before handing off this checkout.
        set_tree_owner_mode(
            &common_git_dir.join("objects"),
            core_uid,
            core_gid,
            0o755,
            0o444,
        )
        .map_err(|error| error.to_string())?;
    }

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
    let contents = String::from_utf8(crate::envelope_io::read_limited_nofollow(
        &worktree.join(".git"),
        16 * 1024,
    )?)
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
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

/// Return the canonical worktree path only when it is a safe managed path. Cleanup and isolation
/// deliberately require exactly `<root>/<claim>/<job>/<attempt>`; malformed database rows never
/// authorize filesystem mutation.
pub(crate) fn safe_managed_worktree_path(root: &Path, requested: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(root)?;
    let canonical_root = root.canonicalize()?;
    let (lexical, _) = inspect_managed_path(&canonical_root, requested)?;
    let canonical = canonicalize_allow_missing(&lexical)?;
    if !path_is_within(&canonical, &canonical_root) || paths_equal(&canonical, &canonical_root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree path resolves outside its managed root",
        ));
    }
    Ok(canonical)
}

// 唯有逐層確認沒有符號連結，且某一層確實不存在，才能略過已刪除的登記。
// 任何實際操作仍須經過上面的 canonical 路徑檢查。
fn inspect_managed_path(canonical_root: &Path, requested: &str) -> io::Result<(PathBuf, bool)> {
    let requested_path = PathBuf::from(requested.replace('\\', "/"));
    if requested_path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree path contains a parent component",
        ));
    }
    let candidate = if requested_path.is_absolute() {
        requested_path
    } else {
        canonical_root.join(requested_path)
    };
    let lexical = lexical_normalize(&candidate)?;
    let relative = strip_worktree_root_prefix(&lexical, canonical_root).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worktree path is outside its managed root",
        )
    })?;
    let components = relative.components().collect::<Vec<_>>();
    if components.len() != 3
        || components
            .iter()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "managed worktree path must have exactly three normal components",
        ));
    }

    let mut current = canonical_root.to_path_buf();
    for component in components {
        let Component::Normal(name) = component else {
            unreachable!("normal components were checked above")
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "managed worktree path contains a symbolic link",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((lexical, true)),
            Err(error) => return Err(error),
        }
    }
    Ok((lexical, false))
}

fn lexical_normalize(path: &Path) -> io::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "worktree path contains a parent component",
                ));
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

/// 清單升級時只允許原先登記的 claim、job 與 attempt 使用舊路徑。
/// 新 worktree 一律建立在該 repo 的專屬目錄。
pub(crate) struct WorktreeRoots<'a> {
    pub current: &'a Path,
    pub legacy: Option<&'a Path>,
}

impl WorktreeRoots<'_> {
    pub fn registered(&self, intent: &WorktreeIntent) -> io::Result<PathBuf> {
        safe_managed_worktree_path(self.root_for(intent), &intent.path)
    }

    fn root_for(&self, intent: &WorktreeIntent) -> &Path {
        if let Some(root) = self.legacy {
            let expected = root
                .join(intent.claim.as_ref())
                .join(intent.job.job.as_ref())
                .join(intent.job.attempt.to_string());
            if valid_managed_claim(intent.claim.as_ref())
                && valid_managed_identifier(intent.job.job.as_ref())
                && paths_equal(Path::new(&intent.path.replace('\\', "/")), &expected)
            {
                return root;
            }
        }
        self.current
    }
}

/// 舊根目錄只掃一次，所有 repo 的登記都受保護，包含暫時讀不到的 repo。
fn reconcile_legacy_orphans(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    now_unix: u64,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    let root = Path::new(&config.paths.worktree_root);
    crate::config::check_directory_chain(root, true)?;
    crate::config::check_directory_chain(Path::new(&config.paths.isolation_root), true)?;
    if !root.is_dir() {
        return Ok(());
    }
    let root = root.canonicalize()?;
    let mut paths = managed_worktree_directories(&root)?
        .into_iter()
        .map(|path| {
            let text = observation_path_text(&path);
            (path, text)
        })
        .collect::<BTreeMap<_, _>>();
    if paths.is_empty() {
        return Ok(());
    }
    let mut statement = connection
        .prepare("SELECT path FROM worktrees")
        .map_err(sql_io)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(sql_io)?;
    for row in rows {
        let raw = row.map_err(sql_io)?;
        if let Some(path) = safe_managed_worktree_path(&root, &raw)
            .ok()
            .or_else(|| managed_depth_ancestor_for_unsafe_path(&root, &raw))
        {
            paths.remove(&path);
        }
    }
    isolate_orphans(config, connection, &root, paths, now_unix, doctor);
    Ok(())
}

/// Reconcile registered paths, managed orphans, and Git's prunable records. This runs before
/// launch on daemon startup and again on every daemon iteration.
pub fn worktree_reconcile(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    now_unix: u64,
) -> Vec<DoctorEntry> {
    if config.repos.is_empty() {
        return reconcile_worktrees(config, connection, now_unix, None)
            .unwrap_or_else(|error| vec![reconcile_error(error)]);
    }
    let mut entries = Vec::new();
    if let Err(error) = reconcile_legacy_orphans(config, connection, now_unix, &mut entries) {
        entries.push(reconcile_error(error));
    }
    for repo in &config.repos {
        let result = config.for_repo(&repo.repo_id).and_then(|scoped| {
            let Some(_access) = crate::gates::RepoAccess::try_acquire(
                Path::new(&scoped.repo_dir),
                crate::gates::supports_sync(config),
            ) else {
                return Ok(Vec::new());
            };
            if config.registration_changed() {
                return Ok(Vec::new());
            }
            reconcile_worktrees(
                &scoped,
                connection,
                now_unix,
                Some((&repo.repo_id, Path::new(&config.paths.worktree_root))),
            )
        });
        for mut entry in result.unwrap_or_else(|error| vec![reconcile_error(error)]) {
            entry.detail = format!("repo={} {}", repo.repo_id, entry.detail);
            entries.push(entry);
        }
    }
    entries
}

fn reconcile_error(error: io::Error) -> DoctorEntry {
    worktree_doctor(
        DoctorKind::WorktreeKept,
        None,
        None,
        format!("worktree reconciliation deferred: {error}"),
    )
}

fn reconcile_worktrees(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    now_unix: u64,
    scope: Option<(&str, &Path)>,
) -> io::Result<Vec<DoctorEntry>> {
    let repo_id = scope.map(|(id, _)| id);
    let configured_root = Path::new(&config.paths.worktree_root);
    let root = canonicalize_allow_missing(configured_root)?;
    let repo = PathBuf::from(&config.repo_dir).canonicalize()?;
    // A managed root under the main checkout is valid. Reject only a root that contains the
    // checkout, because scanning it would put the checkout inside the managed range.
    if path_is_within(&repo, &root) {
        return Ok(vec![worktree_doctor(
            DoctorKind::WorktreeKept,
            None,
            None,
            format!(
                "worktree_root 包含主 checkout，設定不合理；未執行盤點、刪除、隔離或 prune：repo_dir={} worktree_root={}",
                repo.display(),
                root.display()
            ),
        )]);
    }
    fs::create_dir_all(&root)?;
    let root = root.canonicalize()?;
    let git = GitCli::open(PathBuf::from(&config.repo_dir)).map_err(git_io)?;
    let mut doctor = Vec::new();
    let roots = WorktreeRoots {
        current: &root,
        legacy: scope.map(|(_, root)| root),
    };
    let (records, absent) = load_worktree_records(connection, repo_id, &roots)?;
    let mut registered = BTreeMap::new();
    let mut unsafe_registered_ancestors = BTreeSet::new();
    for record in &records {
        match roots.registered(&record.intent) {
            Ok(path) => {
                registered.insert(path, record);
            }
            Err(error) => {
                if let Some(ancestor) =
                    managed_depth_ancestor_for_unsafe_path(&root, &record.intent.path)
                {
                    unsafe_registered_ancestors.insert(ancestor);
                }
                doctor.push(worktree_doctor(
                    DoctorKind::WorktreeKept,
                    Some(record.intent.claim.clone()),
                    Some(record.intent.job.clone()),
                    format!(
                        "unsafe registered worktree path kept: {} ({error})",
                        record.intent.path
                    ),
                ));
            }
        }
    }

    let git_worktrees = git.worktree_list().map_err(git_io)?;
    let mut orphan_paths = BTreeMap::<PathBuf, String>::new();
    for git_record in &git_worktrees {
        let raw_path = PathBuf::from(&git_record.path);
        let canonical = canonicalize_allow_missing(&raw_path)?;
        if paths_equal(&canonical, &repo) || absent.contains(&canonical) {
            continue;
        }
        if let Some(record) = registered.get(&canonical) {
            if record.is_deleted() {
                continue;
            }
            if !record.is_created() {
                if let Some(head) = git_record.head.as_ref() {
                    match worktree_checkout_complete(&git, &canonical, git_record, head) {
                        Ok(true) => {
                            append_worktree_event(
                                connection,
                                &record.intent.id,
                                &WorktreeEvent::Created,
                            )
                            .map_err(store_io)?;
                        }
                        Ok(false) => doctor.push(worktree_doctor(
                            DoctorKind::WorktreeKept,
                            Some(record.intent.claim.clone()),
                            Some(record.intent.job.clone()),
                            format!("incomplete intended worktree kept: {}", record.intent.path),
                        )),
                        Err(error) => doctor.push(worktree_doctor(
                            DoctorKind::WorktreeKept,
                            Some(record.intent.claim.clone()),
                            Some(record.intent.job.clone()),
                            format!("intended worktree verification failed: {error}"),
                        )),
                    }
                }
            }
            continue;
        }
        match safe_managed_worktree_path(&root, &git_record.path) {
            Ok(path) => {
                if !git_record.prunable {
                    orphan_paths
                        .entry(path.clone())
                        .or_insert_with(|| observation_path_text(&path));
                }
            }
            Err(_) => {
                if !git_record.prunable {
                    doctor.push(worktree_doctor(
                        DoctorKind::WorktreeKept,
                        None,
                        None,
                        format!(
                            "管理範圍外的 worktree，未處理：{}",
                            display_path_text(&git_record.path)
                        ),
                    ));
                }
            }
        }
    }

    for path in managed_worktree_directories(&root)? {
        if paths_equal(&path, &repo)
            || registered.contains_key(&path)
            || absent.contains(&path)
            || unsafe_registered_ancestors.contains(&path)
        {
            continue;
        }
        orphan_paths
            .entry(path.clone())
            .or_insert_with(|| path.to_string_lossy().replace('\\', "/"));
    }

    let isolation_blocked = isolate_orphans(
        config,
        connection,
        &root,
        orphan_paths,
        now_unix,
        &mut doctor,
    );

    let removal_records = if records.iter().any(|record| !record.is_deleted()) {
        mark_eligible_worktrees_deleted(connection, &roots, &records, now_unix, &mut doctor)?;
        load_worktree_records(connection, repo_id, &roots)?.0
    } else {
        records
    };

    // Deleted is a durable removal request. A crash or earlier failure leaves the record in
    // place and the next daemon iteration retries the physical removal.
    for record in &removal_records {
        if !record.is_deleted() {
            continue;
        }
        let Ok(path) = roots.registered(&record.intent) else {
            continue;
        };
        let present = match fs::symlink_metadata(&path) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                doctor.push(worktree_doctor(
                    DoctorKind::WorktreeKept,
                    Some(record.intent.claim.clone()),
                    Some(record.intent.job.clone()),
                    format!(
                        "could not inspect deleted worktree path {}: {error}",
                        path.display()
                    ),
                ));
                continue;
            }
        };
        if present && !crate::gates::git_effects_open(connection)? {
            doctor.push(worktree_doctor(
                DoctorKind::WorktreeKept,
                Some(record.intent.claim.clone()),
                Some(record.intent.job.clone()),
                format!("ReleaseSwitch: worktree retained: {}", path.display()),
            ));
            continue;
        }
        if present {
            crate::crash_point::crash_point(
                crate::crash_point::CrashPoint::WorktreeAfterDeletedBeforeRemove,
            );
            match remove_worktree_for_cleanup(&git, &path) {
                Ok(()) => {}
                Err(error) => {
                    let reason = error.to_string();
                    if let Err(store_error) = thala_store::write::record_worktree_cleanup_failed(
                        connection,
                        &record.intent.id,
                        &reason,
                    ) {
                        if fs::symlink_metadata(&path).is_ok() {
                            doctor.push(worktree_doctor(
                                DoctorKind::WorktreeCleanupFailed,
                                Some(record.intent.claim.clone()),
                                Some(record.intent.job.clone()),
                                format!(
                                    "{reason}; could not persist cleanup failure: {store_error}"
                                ),
                            ));
                        }
                    } else if fs::symlink_metadata(&path).is_ok() {
                        doctor.push(worktree_doctor(
                            DoctorKind::WorktreeCleanupFailed,
                            Some(record.intent.claim.clone()),
                            Some(record.intent.job.clone()),
                            reason,
                        ));
                    }
                    continue;
                }
            }
        }
    }

    let latest = git.worktree_list().map_err(git_io)?;
    if !isolation_blocked && crate::gates::git_effects_open(connection)? {
        let unsafe_prunable = latest
            .iter()
            .filter(|record| record.prunable)
            .find(|record| {
                safe_managed_worktree_path(&root, &record.path).is_err()
                    && !roots.legacy.is_some_and(|legacy| {
                        safe_managed_worktree_path(legacy, &record.path)
                            .is_ok_and(|path| claim_for_managed_path(legacy, &path).is_some())
                    })
            });
        if let Some(record) = unsafe_prunable {
            doctor.push(worktree_doctor(
                DoctorKind::WorktreeKept,
                None,
                None,
                format!(
                    "管理範圍外有可清除的 worktree 紀錄，未執行 prune：{}",
                    display_path_text(&record.path)
                ),
            ));
        } else if let Err(error) = git.worktree_prune() {
            doctor.push(worktree_doctor(
                DoctorKind::WorktreeKept,
                None,
                None,
                format!("git worktree prune failed: {error}"),
            ));
        }
    }
    cleanup_closed_claim_refs(connection, &git, &roots, &mut doctor, repo_id)?;
    Ok(doctor)
}

fn isolate_orphans(
    config: &crate::config::DaemonConfig,
    connection: &Connection,
    root: &Path,
    orphan_paths: BTreeMap<PathBuf, String>,
    now_unix: u64,
    doctor: &mut Vec<DoctorEntry>,
) -> bool {
    let mut isolation_blocked = false;
    for (path, observed_path) in &orphan_paths {
        if let Err(error) = persist_unregistered_worktree_observation(
            connection,
            Path::new(&config.paths.runtime_root),
            observed_path,
            now_unix,
        ) {
            isolation_blocked = true;
            doctor.push(worktree_doctor(
                DoctorKind::WorktreeKept,
                None,
                None,
                format!(
                    "orphan evidence could not be persisted; path kept: {} ({error})",
                    path.display()
                ),
            ));
        }
    }
    pause_after_worktree_observation_for_test();
    if !isolation_blocked {
        for (path, observed_path) in &orphan_paths {
            if let Err(error) = safe_managed_worktree_path(root, &path.to_string_lossy()) {
                doctor.push(worktree_doctor(
                    DoctorKind::WorktreeKept,
                    claim_for_managed_path(root, path),
                    None,
                    format!(
                        "unsafe worktree path kept without isolation: {} ({error})",
                        path.display()
                    ),
                ));
                continue;
            }
            match isolate_managed_orphan(
                connection,
                root,
                Path::new(&config.paths.isolation_root),
                path,
                observed_path,
                now_unix,
            ) {
                Ok(destination) => doctor.push(worktree_doctor(
                    DoctorKind::WorktreeIsolated,
                    claim_for_managed_path(root, path),
                    None,
                    format!("{} -> {}", path.display(), destination.display()),
                )),
                Err(error) => {
                    isolation_blocked = true;
                    doctor.push(worktree_doctor(
                        DoctorKind::WorktreeKept,
                        claim_for_managed_path(root, path),
                        None,
                        format!(
                            "orphan path kept because isolation failed: {} ({error})",
                            path.display()
                        ),
                    ));
                }
            }
        }
    }

    isolation_blocked
}

fn remove_worktree_for_cleanup(git: &GitCli, path: &Path) -> io::Result<()> {
    #[cfg(feature = "test-support")]
    {
        let mut fail_path = REMOVE_FAILURE_PATH
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("remove failure hook mutex poisoned");
        if fail_path
            .as_ref()
            .is_some_and(|fail_path| paths_equal(fail_path, path))
        {
            *fail_path = None;
            return Err(io::Error::other("injected worktree remove failure"));
        }
    }
    match git.worktree_remove(path) {
        Ok(()) => Ok(()),
        Err(remove_error) => {
            let still_registered = git
                .worktree_list()
                .map_err(git_io)?
                .iter()
                .any(|record| worktree_path_matches(&record.path, path));
            if still_registered {
                return Err(git_io(remove_error));
            }

            // Git can unregister the worktree before failing to remove its directory (for
            // example, when the parent is read-only). Once Deleted is durable and the caller
            // has validated the managed path, finish removing that now-unregistered residue.
            fs::remove_dir_all(path)
        }
    }
}

#[cfg(feature = "test-support")]
fn pause_after_worktree_observation_for_test() {
    let pause = OBSERVATION_PAUSE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .expect("observation pause hook mutex poisoned")
        .take();
    if let Some((marker, release)) = pause {
        let _ = fs::write(marker, b"worktree observation persisted");
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !release.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(not(feature = "test-support"))]
fn pause_after_worktree_observation_for_test() {}

fn mark_eligible_worktrees_deleted(
    connection: &Connection,
    roots: &WorktreeRoots,
    records: &[WorktreeRecord],
    now_unix: u64,
    doctor: &mut Vec<DoctorEntry>,
) -> io::Result<()> {
    let Some(runtime) = thala_store::facts::load_runtime_instance(connection).map_err(store_io)?
    else {
        return Ok(());
    };
    let mut claims = records
        .iter()
        .filter(|record| !record.is_deleted())
        .map(|record| record.intent.claim.clone())
        .collect::<Vec<_>>();
    claims.sort_unstable();
    claims.dedup();

    for claim in claims {
        let facts = match thala_store::facts::load_claim_facts_with_runtime(
            connection,
            &claim,
            &runtime.runtime_instance_id,
            now_unix,
        ) {
            Ok(facts) => facts,
            Err(error) => {
                doctor.push(worktree_doctor(
                    DoctorKind::WorktreeKept,
                    Some(claim.clone()),
                    None,
                    format!("worktree cleanup facts unavailable; paths kept: {error}"),
                ));
                continue;
            }
        };
        for record in facts.worktrees.iter().filter(|record| !record.is_deleted()) {
            if let Err(error) = roots.registered(&record.intent) {
                doctor.push(worktree_doctor(
                    DoctorKind::WorktreeKept,
                    Some(record.intent.claim.clone()),
                    Some(record.intent.job.clone()),
                    format!(
                        "unsafe registered worktree path kept: {} ({error})",
                        record.intent.path
                    ),
                ));
                continue;
            }
            let condition = thala_domain::worktree::worktree_condition_with_exit(&facts, record);
            if thala_domain::worktree::worktree_cleanup(record, &condition)
                != thala_domain::worktree::WorktreeOutcome::Delete
            {
                continue;
            }
            crate::crash_point::crash_point(
                crate::crash_point::CrashPoint::WorktreeAfterRefPersistedBeforeDeleted,
            );
            match thala_store::write::append_worktree_deleted_if_deletable(
                connection,
                &record.intent.id,
                now_unix,
            )
            .map_err(store_io)?
            {
                WorktreeOutcome::Delete => {}
                WorktreeOutcome::Keep { reasons } => doctor.push(worktree_doctor(
                    DoctorKind::WorktreeKept,
                    Some(record.intent.claim.clone()),
                    Some(record.intent.job.clone()),
                    format!(
                        "worktree deletion conditions changed during recheck; kept: {reasons:?}"
                    ),
                )),
            }
        }
    }
    Ok(())
}

fn load_worktree_records(
    connection: &Connection,
    repo_id: Option<&str>,
    roots: &WorktreeRoots,
) -> io::Result<(Vec<WorktreeRecord>, BTreeSet<PathBuf>)> {
    let intents = {
        let mut statement = connection
            .prepare(
                "SELECT worktree_id, job_id, attempt, claim_id, path, branch, temp_ref,
                        deleted_seq IS NOT NULL AND EXISTS (
                            SELECT 1 FROM worktree_events e WHERE e.worktree_id = worktrees.worktree_id
                              AND e.seq = worktrees.deleted_seq AND e.kind = 'deleted'
                        )
                 FROM worktrees WHERE (?1 IS NULL OR claim_id IN (SELECT claim_id FROM claims WHERE repo = ?1))
                 ORDER BY created_seq, worktree_id",
            )
            .map_err(sql_io)?;
        let rows = statement
            .query_map([repo_id], |row| {
                let intent = WorktreeIntent {
                    id: thala_domain::ids::WorktreeId(row.get(0)?),
                    job: thala_domain::job::JobRef {
                        job: thala_domain::ids::JobId::from(row.get::<_, String>(1)?),
                        attempt: row.get(2)?,
                    },
                    claim: thala_domain::ids::ClaimId::from(row.get::<_, String>(3)?),
                    path: row.get(4)?,
                    branch: row
                        .get::<_, Option<String>>(5)?
                        .map(thala_domain::ids::BranchName::from),
                    temp_ref: row.get(6)?,
                };
                Ok((intent, row.get::<_, bool>(7)?))
            })
            .map_err(sql_io)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_io)?
    };
    // 舊目錄來自設定，先確認實際位置。不能確認時交回 registered 完整檢查。
    let legacy = roots.legacy.and_then(|path| path.canonicalize().ok());
    let canonical = WorktreeRoots {
        current: roots.current,
        legacy: legacy.as_deref(),
    };
    let mut records = Vec::new();
    let mut absent = BTreeSet::new();
    for (intent, deleted) in intents {
        if deleted {
            if let Ok((path, true)) =
                inspect_managed_path(canonical.root_for(&intent), &intent.path)
            {
                // Git 可能仍有這筆登記，不可誤判成孤兒。下次盤點仍會重新看實際路徑。
                absent.insert(path);
                continue;
            }
        }
        records.push(load_worktree_record(connection, &intent)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "registered worktree disappeared",
            )
        })?);
    }
    Ok((records, absent))
}

/// An unsafe registered worktree may be nested below a directory that the orphan scanner would
/// otherwise mistake for a three-component orphan. Protect that containing path from isolation.
fn managed_depth_ancestor_for_unsafe_path(root: &Path, requested: &str) -> Option<PathBuf> {
    let requested_path = PathBuf::from(requested.replace('\\', "/"));
    let candidate = if requested_path.is_absolute() {
        requested_path
    } else {
        root.join(requested_path)
    };
    let lexical = lexical_normalize(&candidate).ok()?;
    let relative = strip_worktree_root_prefix(&lexical, root)?;
    let components = relative.components().collect::<Vec<_>>();
    if components.len() <= 3
        || components
            .iter()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let ancestor = components[..3]
        .iter()
        .fold(root.to_path_buf(), |path, component| {
            path.join(component.as_os_str())
        });
    safe_managed_worktree_path(root, &ancestor.to_string_lossy()).ok()
}

pub(crate) fn managed_worktree_directories(root: &Path) -> io::Result<Vec<PathBuf>> {
    fn descend(current: &Path, depth: usize, output: &mut Vec<PathBuf>) -> io::Result<()> {
        if depth == 3 {
            output.push(current.to_path_buf());
            return Ok(());
        }
        for entry in fs::read_dir(current)? {
            let entry = entry?;
            if depth == 0 && entry.file_name() == crate::config::REPO_SUBDIR {
                continue;
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                descend(&entry.path(), depth + 1, output)?;
            }
        }
        Ok(())
    }
    let mut directories = Vec::new();
    if root.is_dir() {
        descend(root, 0, &mut directories)?;
    }
    Ok(directories
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect())
}

fn persist_unregistered_worktree_observation(
    connection: &Connection,
    runtime_root: &Path,
    path: &str,
    observed_unix: u64,
) -> io::Result<()> {
    let jobs = thala_store::facts::load_uncollected_launched_jobs(connection).map_err(store_io)?;
    for job in jobs
        .into_iter()
        .filter(|job| job.persona == thala_domain::persona::Persona::Builder)
    {
        let runtime_dir = runtime_root.join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let terminal = runtime_dir.join("terminal.json");
        match fs::symlink_metadata(&terminal) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => continue,
            Err(error) => return Err(error),
        }
        let launch_path = runtime_dir.join("launch.json");
        let bytes = crate::envelope_io::read_limited_nofollow(&launch_path, 4 * 1024 * 1024)?;
        let launch: thala_domain::job::LaunchRecord = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if launch.job != job.r#ref
            || launch.persona != thala_domain::persona::Persona::Builder
            || launch
                .worktrees_before
                .iter()
                .any(|before| worktree_path_matches(before, Path::new(path)))
        {
            continue;
        }
        let observations_path = runtime_dir.join("unregistered-worktrees.json");
        let mut paths = Vec::<String>::new();
        let mut observations = Vec::<serde_json::Value>::new();
        match crate::envelope_io::read_limited_nofollow(&observations_path, 1024 * 1024) {
            Ok(bytes) => {
                let value: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if let Some(array) = value.as_array() {
                    paths.extend(
                        array
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_owned),
                    );
                } else if let Some(array) = value.get("paths").and_then(serde_json::Value::as_array)
                {
                    paths.extend(
                        array
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_owned),
                    );
                    observations.extend(
                        value
                            .get("observations")
                            .and_then(serde_json::Value::as_array)
                            .into_iter()
                            .flatten()
                            .cloned(),
                    );
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unregistered worktree observations have invalid shape",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if !paths.iter().any(|existing| existing == path) {
            paths.push(path.to_owned());
            observations.push(serde_json::json!({"path": path, "observed_unix": observed_unix}));
        }
        let updated = serde_json::json!({"paths": paths, "observations": observations});
        let encoded = serde_json::to_vec(&updated)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if encoded.len() > 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unregistered worktree observation would exceed the 1 MiB read limit",
            ));
        }
        crate::envelope_io::write_json_atomic(observations_path, &updated)?;
    }
    Ok(())
}

fn isolate_managed_orphan(
    connection: &Connection,
    worktree_root: &Path,
    isolation_root: &Path,
    path: &Path,
    observed_path: &str,
    now_unix: u64,
) -> io::Result<PathBuf> {
    if fs::symlink_metadata(path)
        .map(|metadata| !metadata.is_dir() || metadata.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "orphan path is not a real directory",
        ));
    }
    fs::create_dir_all(isolation_root)?;
    let basename = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "orphan has no basename"))?;
    let mut stamp = now_unix;
    let destination = loop {
        let candidate = isolation_root.join(format!("{stamp}-{}", basename.to_string_lossy()));
        match fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => break candidate,
            Ok(_) => stamp = stamp.saturating_add(1),
            Err(error) => return Err(error),
        }
    };
    fs::rename(path, &destination)?;
    if let Some(claim) = claim_for_managed_path(worktree_root, path) {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1)",
                [claim.as_ref()],
                |row| row.get(0),
            )
            .map_err(sql_io)?;
        if exists {
            if let Err(error) = thala_store::write::classify_worktree_directory(
                connection,
                &claim,
                observed_path,
                true,
            ) {
                let rollback = fs::rename(&destination, path);
                return Err(io::Error::other(match rollback {
                    Ok(()) => format!("could not persist unregistered worktree hint: {error}"),
                    Err(rollback_error) => format!(
                        "could not persist unregistered worktree hint: {error}; isolation rollback failed: {rollback_error}"
                    ),
                }));
            }
        }
    }
    Ok(destination)
}

pub(crate) fn claim_for_managed_path(
    root: &Path,
    path: &Path,
) -> Option<thala_domain::ids::ClaimId> {
    let relative = strip_worktree_root_prefix(path, root)?;
    let Component::Normal(claim) = relative.components().next()? else {
        return None;
    };
    let claim = claim.to_str()?;
    valid_managed_claim(claim).then(|| thala_domain::ids::ClaimId::from(claim.to_owned()))
}

fn valid_managed_claim(value: &str) -> bool {
    valid_managed_identifier(value) || thala_domain::child_claim::is_child_claim_id(value)
}

fn valid_managed_identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

// 每個 repo 各列舉一次分支與 ship ref。只認完整的第一段，避免把相似 ID
// 或沒有下層路徑的 ref 當成某張 claim 的清理對象。
fn refs_by_claim(
    git: &GitCli,
    prefix: &str,
) -> io::Result<BTreeMap<String, BTreeMap<String, CommitId>>> {
    let mut grouped = BTreeMap::new();
    for (name, commit) in git.for_each_ref(prefix).map_err(git_io)? {
        if let Some((claim, _)) = name.strip_prefix(prefix).and_then(|s| s.split_once('/')) {
            grouped
                .entry(claim.to_owned())
                .or_insert_with(BTreeMap::new)
                .insert(name, commit);
        }
    }
    Ok(grouped)
}

fn cleanup_closed_claim_refs(
    connection: &Connection,
    git: &GitCli,
    roots: &WorktreeRoots,
    doctor: &mut Vec<DoctorEntry>,
    repo_id: Option<&str>,
) -> io::Result<()> {
    let mut claims = {
        let mut statement = connection
            // Git 上的 ref 可能先於回收紀錄消失。未回收與升級前未登記的 ship 都要對帳。
            .prepare(
                "SELECT claim_id, claim_id IN (
                     SELECT claim_id FROM ship_refs WHERE recycled_seq IS NULL
                     UNION ALL
                     SELECT s.claim_id FROM ship_candidates s WHERE NOT EXISTS (
                         SELECT 1 FROM ship_refs r WHERE r.ship_candidate_id = s.ship_candidate_id
                     )
                 ) FROM claims WHERE closure_kind IS NOT NULL AND (?1 IS NULL OR repo = ?1)
                 ORDER BY claim_id",
            )
            .map_err(sql_io)?;
        let rows = statement
            .query_map([repo_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            })
            .map_err(sql_io)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_io)?
    };
    claims.retain(|(claim, _)| {
        if valid_managed_claim(claim) {
            return true;
        }
        doctor.push(worktree_doctor(
            DoctorKind::WorktreeKept,
            Some(thala_domain::ids::ClaimId::from(claim.clone())),
            None,
            "unsafe claim identifier; Git references were not inspected or deleted".into(),
        ));
        false
    });
    if claims.is_empty() {
        return Ok(());
    }
    let mut branches = refs_by_claim(git, "refs/heads/thala/")?;
    let mut temporary = refs_by_claim(git, "refs/thala/ship/")?;
    claims.retain(|(id, pending)| {
        *pending || branches.contains_key(id) || temporary.contains_key(id)
    });
    if claims.is_empty() {
        return Ok(());
    }
    // 只有確實有 ref 要處理時才重新確認 worktree 是否全數移除。
    let (records, _) = load_worktree_records(connection, repo_id, roots)?;
    let registered = if claims.iter().any(|(_, pending)| *pending) {
        thala_store::facts::load_ship_refs(connection, false).map_err(store_io)?
    } else {
        Vec::new()
    };
    for (claim, pending) in claims {
        let local = branches.remove(&claim).unwrap_or_default();
        let live = temporary.remove(&claim).unwrap_or_default();
        if records
            .iter()
            .filter(|record| record.intent.claim.as_ref() == claim)
            .any(|record| {
                if !record.is_deleted() {
                    return true;
                }
                match roots.registered(&record.intent) {
                    Ok(path) => match fs::symlink_metadata(path) {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                        Ok(_) | Err(_) => true,
                    },
                    Err(_) => true,
                }
            })
        {
            continue;
        }
        for reference in local.keys() {
            doctor.push(worktree_doctor(
                DoctorKind::LocalBranchResidual,
                Some(thala_domain::ids::ClaimId::from(claim.clone())),
                None,
                format!("{reference}: Core GitOperation DeleteBranch pending"),
            ));
        }
        let claim_id = thala_domain::ids::ClaimId::from(claim.clone());
        let ships = if pending {
            thala_store::facts::load_ship_candidates(connection, &claim_id).map_err(store_io)?
        } else {
            Vec::new()
        };
        let mut references = live
            .keys()
            .map(|reference| (reference.clone(), None))
            .collect::<BTreeMap<_, _>>();
        for record in registered
            .iter()
            .filter(|record| record.claim == claim_id && record.recycled_seq.is_none())
        {
            references.insert(record.reference.clone(), Some((record.clone(), false)));
        }
        // Pre-0005 operations have no registration. Include their canonical ref even when
        // absent, so a crash after Git deletion and before the atomic backfill can recover.
        for ship in ships {
            if registered
                .iter()
                .any(|record| record.ship_candidate == ship.id)
            {
                continue;
            }
            let reference = format!("refs/thala/ship/{claim}/{}", ship.id);
            references.insert(
                reference.clone(),
                Some((
                    thala_domain::ship_candidate::ShipRefRecord {
                        ship_candidate: ship.id,
                        claim: claim_id.clone(),
                        reference,
                        created_seq: ship.created_seq,
                        recycled_seq: None,
                    },
                    true,
                )),
            );
        }
        for (reference, record) in references {
            if !crate::gates::git_effects_open(connection)? {
                doctor.push(worktree_doctor(
                    DoctorKind::TemporaryRefResidual,
                    Some(claim_id.clone()),
                    None,
                    format!("{reference}: ReleaseSwitch 期間只報告，暫停回收"),
                ));
                continue;
            }
            // Closing the claim authorizes cleanup of its entire temporary prefix.
            // A legacy ref without a candidate cannot satisfy ship_refs' foreign key,
            // but must still be removed by the M3 cleanup contract.
            let deletion = match live.get(&reference) {
                Some(expected) => git
                    .run_with_timeout(
                        ["update-ref", "-d", &reference, expected.as_ref()],
                        Duration::from_secs(10),
                    )
                    .map(|_| ())
                    .map_err(git_io),
                None => delete_ref_if_present(git, &reference),
            };
            if let Err(error) = deletion {
                doctor.push(worktree_doctor(
                    DoctorKind::TemporaryRefResidual,
                    Some(claim_id.clone()),
                    None,
                    format!("{reference}: {error}"),
                ));
                continue;
            }
            let Some((record, existing)) = record else {
                // Orphan refs have no candidate for ship_refs' FK. The r9 ruling
                // keeps prefix cleanup and records the deletion in its report and
                // doctor entries instead of inventing a candidate or schema.
                let deleted_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let detail =
                    format!("孤兒 ship ref 已刪除：{reference}；deleted_unix={deleted_unix}");
                eprintln!("{detail}");
                doctor.push(worktree_doctor(
                    DoctorKind::TemporaryRefResidual,
                    Some(claim_id.clone()),
                    None,
                    detail,
                ));
                continue;
            };
            // Git I/O stays outside the store transaction. Backfill and recycling share
            // one commit; the immutable M3 candidate also recovers a rolled-back insert.
            // A bookkeeping failure must not prevent deletion of the remaining refs.
            let bookkeeping = (|| -> io::Result<()> {
                let transaction = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Immediate,
                )
                .map_err(sql_io)?;
                let seq = thala_store::seq::next_seq(&transaction).map_err(store_io)?;
                if existing {
                    transaction.execute(
                        "INSERT INTO ship_refs(ship_candidate_id, claim_id, ref_name, created_seq) VALUES (?1, ?2, ?3, ?4)",
                        rusqlite::params![record.ship_candidate.as_ref(), record.claim.as_ref(), &record.reference, record.created_seq.0],
                    ).map_err(sql_io)?;
                }
                transaction.execute(
                    "UPDATE ship_refs SET recycled_seq = ?1 WHERE ship_candidate_id = ?2 AND recycled_seq IS NULL",
                    rusqlite::params![seq, record.ship_candidate.as_ref()],
                ).map_err(sql_io)?;
                transaction.commit().map_err(sql_io)
            })();
            if let Err(error) = bookkeeping {
                doctor.push(worktree_doctor(
                    DoctorKind::TemporaryRefResidual,
                    Some(claim_id.clone()),
                    None,
                    format!("{reference}: 回收記帳失敗，下一輪重試：{error}"),
                ));
                continue;
            }
            if existing {
                eprintln!(
                    "ship ref 回收來源：既有 ref {reference}（created_seq={}）",
                    record.created_seq.0
                );
            }
        }
    }
    Ok(())
}

fn delete_ref_if_present(git: &GitCli, reference: &str) -> io::Result<()> {
    let Some((_, expected)) = git
        .for_each_ref(reference)
        .map_err(git_io)?
        .into_iter()
        .find(|(name, _)| name == reference)
    else {
        return Ok(());
    };
    match git.run_with_timeout(
        ["update-ref", "-d", reference, expected.as_ref()],
        Duration::from_secs(10),
    ) {
        Ok(_) => Ok(()),
        Err(error) => {
            let current = git
                .for_each_ref(reference)
                .map_err(git_io)?
                .into_iter()
                .find_map(|(name, commit)| (name == reference).then_some(commit));
            if current.is_none() {
                Ok(())
            } else {
                Err(git_io(error))
            }
        }
    }
}

fn worktree_doctor(
    kind: DoctorKind,
    claim: Option<thala_domain::ids::ClaimId>,
    job: Option<thala_domain::job::JobRef>,
    detail: String,
) -> DoctorEntry {
    DoctorEntry {
        kind,
        claim,
        job,
        detail,
    }
}
