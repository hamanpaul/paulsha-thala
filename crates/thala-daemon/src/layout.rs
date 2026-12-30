//! Create only the missing directories required before the daemon opens its store.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path};

use crate::config::{DaemonConfig, DeploymentKind};

const LAYOUT_MARKER: &str = ".layout-initializing.json";

/// Prepare a new Local state directory before taking the daemon singleton lock.
/// The same durable layout intent covers interruption between mkdir and chown.
#[cfg(target_os = "linux")]
pub fn prepare_local_state_directory(config: &DaemonConfig) -> io::Result<()> {
    if config.deployment == DeploymentKind::Local
        && crate::platform::unix::is_root()
        && !config.persona_uids.is_empty()
    {
        if let Some(core) = config.core_uid {
            ensure_local_state(Path::new(&config.paths.state_dir), core)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_local_state(path: &Path, core: (u32, u32)) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    let parent = path
        .parent()
        .ok_or_else(|| layout_error(path, "has no parent"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let pending = pending_directories(parent)?;
    if fs::symlink_metadata(path).is_ok()
        && !pending
            .iter()
            .any(|name| Some(name.as_ref()) == path.file_name())
    {
        // Existing state without initialization intent is validated by the normal
        // state/DB ownership checks; it never grants permission to repair it.
        return Ok(());
    }
    ensure_dir(path, Some(core), 0o700)
}

/// Startup step 4 (§5.2): retain the non-bare repository layout selected by O-24.
pub fn ensure_missing(config: &DaemonConfig) -> io::Result<()> {
    ensure_missing_with_owner(config, crate::db::managed_local_uid(config)?)
}

#[cfg(all(test, unix))]
fn ensure_missing_with_root(config: &DaemonConfig, root: bool) -> io::Result<()> {
    ensure_missing_with_owner(
        config,
        crate::db::managed_local_uid_with_root(config, root)?,
    )
}

fn ensure_missing_with_owner(config: &DaemonConfig, owner: Option<(u32, u32)>) -> io::Result<()> {
    if let Some(core) = owner {
        ensure_managed_local_state(Path::new(&config.paths.state_dir), core)?;
        return ensure_git_layout_with_objects(Path::new(&config.repo_dir), core, false);
    }
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let core = config.core_uid.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "container Core UID is required")
    })?;
    ensure_container_layout(config, core)
}

fn ensure_managed_local_state(state: &Path, core: (u32, u32)) -> io::Result<()> {
    ensure_dir(state, Some(core), 0o700)?;
    ensure_dir(&state.join("backups"), Some(core), 0o700)
}

fn ensure_container_layout(config: &DaemonConfig, core: (u32, u32)) -> io::Result<()> {
    let core_owner = Some(core);
    let root_owner = Some((0, 0));
    ensure_dir(Path::new(&config.paths.state_dir), core_owner, 0o700)?;
    ensure_dir(
        &Path::new(&config.paths.state_dir).join("backups"),
        core_owner,
        0o700,
    )?;

    for path in [
        &config.paths.runtime_root,
        &config.paths.worktree_root,
        &config.paths.isolation_root,
        &config.paths.job_home_root,
        &config.paths.skill_mount_root,
        &config.paths.candidate_test_root,
        &config.paths.job_tmp_root,
        &config.paths.attempt_objects_root,
        &config.paths.release_probe_root,
    ] {
        ensure_dir(Path::new(path), root_owner, 0o755)?;
    }

    // Spec 6.5: the skill cache is written by the Core UID and only read by jobs.
    repair_root_owned_directory(Path::new(&config.paths.skill_cache_root), core, 0o755)?;
    ensure_dir(Path::new(&config.paths.skill_cache_root), core_owner, 0o755)?;

    ensure_git_layout(Path::new(&config.repo_dir), core)?;
    ensure_dir(
        Path::new(&config.paths.import_quarantine_root),
        core_owner,
        0o700,
    )?;
    Ok(())
}

/// A volume created before the skill cache became Core-owned holds a root:root
/// directory. Hand over exactly that directory (never a symlink, never its
/// contents) when it is a real directory with the expected mode.
fn repair_root_owned_directory(path: &Path, core: (u32, u32), mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return Ok(());
        };
        if metadata.file_type().is_dir()
            && metadata.uid() == 0
            && metadata.gid() == 0
            && metadata.permissions().mode() & 0o7777 == mode
        {
            set_owner(path, core.0, core.1)?;
        }
    }
    #[cfg(not(unix))]
    let _ = (path, core, mode);
    Ok(())
}

fn ensure_git_layout(repo: &Path, core: (u32, u32)) -> io::Result<()> {
    ensure_git_layout_with_objects(repo, core, true)
}

fn ensure_git_layout_with_objects(
    repo: &Path,
    core: (u32, u32),
    shared_objects: bool,
) -> io::Result<()> {
    let git_dir = repo.join(".git");
    match fs::symlink_metadata(&git_dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::read_dir(repo) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
                Ok(mut entries) => {
                    if entries.next().transpose()?.is_none() {
                        return Ok(());
                    }
                }
            }
            return Err(layout_error(
                &git_dir,
                "does not exist in a nonempty seeded repository",
            ));
        }
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.file_type().is_dir() => {
            return Err(layout_error(&git_dir, "is not a real directory"));
        }
        Ok(_) => {}
    }

    validate_git_layout(&git_dir, core, true)?;
    if shared_objects {
        ensure_shared_objects(&git_dir, core)?;
    }
    let worktrees = git_dir.join("worktrees");
    ensure_dir(&worktrees, Some(core), 0o755)?;
    let placeholder = worktrees.join(".keep");
    if fs::symlink_metadata(&placeholder).is_err() {
        fs::create_dir(&placeholder)?;
        set_owner(&placeholder, core.0, core.1)?;
        set_mode(&placeholder, 0o755)?;
        let locked = placeholder.join("locked");
        fs::write(&locked, b"keep\n")?;
        set_owner(&locked, core.0, core.1)?;
        set_mode(&locked, 0o644)?;
    }
    validate_git_layout(&git_dir, core, false)?;
    Ok(())
}

fn validate_git_layout(
    git_dir: &Path,
    core: (u32, u32),
    allow_missing_worktrees: bool,
) -> io::Result<()> {
    validate_git_component(git_dir, true, core)?;
    validate_git_component(&git_dir.join("config"), false, core)?;
    for name in ["refs", "hooks", "info", "logs"] {
        validate_git_component(&git_dir.join(name), true, core)?;
    }
    let worktrees = git_dir.join("worktrees");
    match fs::symlink_metadata(&worktrees) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && allow_missing_worktrees => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(layout_error(&worktrees, "does not exist"));
        }
        Err(error) => return Err(error),
        Ok(_)
            if allow_missing_worktrees
                && pending_directories(git_dir)?.contains(&"worktrees".to_owned()) => {}
        Ok(_) => validate_git_component(&worktrees, true, core)?,
    }
    let packed_refs = git_dir.join("packed-refs");
    match fs::symlink_metadata(&packed_refs) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(_) => validate_git_component(&packed_refs, false, core)?,
    }
    Ok(())
}

fn validate_git_component(path: &Path, directory: bool, core: (u32, u32)) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            layout_error(path, "does not exist")
        } else {
            error
        }
    })?;
    let valid_type = if directory {
        metadata.file_type().is_dir()
    } else {
        metadata.file_type().is_file()
    };
    if !valid_type {
        return Err(layout_error(
            path,
            if directory {
                "is not a real directory"
            } else {
                "is not a regular file"
            },
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != core.0 || metadata.gid() != core.1 {
            return Err(layout_error(
                path,
                &format!(
                    "owner is {}:{}, expected {}:{}",
                    metadata.uid(),
                    metadata.gid(),
                    core.0,
                    core.1
                ),
            ));
        }
        let mode = metadata.permissions().mode() & 0o7777;
        if mode & 0o022 != 0 {
            return Err(layout_error(
                path,
                &format!("mode is {mode:04o}; group and other write bits must be clear"),
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = core;
    Ok(())
}

pub(crate) fn ensure_shared_objects(git_dir: &Path, core: (u32, u32)) -> io::Result<()> {
    let objects = git_dir.join("objects");
    match fs::symlink_metadata(&objects) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure_dir(&objects, Some(core), 0o755)?;
            ensure_dir(&objects.join("pack"), Some(core), 0o755)?;
            ensure_dir(&objects.join("info"), Some(core), 0o755)?;
            Ok(())
        }
        Err(error) => Err(error),
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(layout_error(&objects, "is a symlink"))
        }
        Ok(metadata) => {
            let mut reconciled = 0;
            let metadata = reconcile_shared_object_mode(&objects, metadata, core, &mut reconciled)?
                .ok_or_else(|| layout_error(&objects, "disappeared during reconciliation"))?;
            reject_shared_object_node(&objects, &metadata, core)?;
            // Reconcile a mkdir/chown intent before the full tree check, just as for worktrees.
            for name in ["pack", "info"] {
                let path = objects.join(name);
                match fs::symlink_metadata(&path) {
                    Ok(metadata) => {
                        reconcile_shared_object_mode(&path, metadata, core, &mut reconciled)?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                ensure_dir(&path, Some(core), 0o755)?;
            }
            validate_objects_tree(&objects, core, &mut reconciled)?;
            if reconciled > 0 {
                eprintln!("[thala] shared objects reconciled: {reconciled}");
            }
            Ok(())
        }
    }
}

// Entries may vanish while a live Core keeps writing (thala-init restarts only the
// daemon): Git renames temporary objects into place. A vanished entry is skipped.
fn validate_objects_tree(root: &Path, core: (u32, u32), reconciled: &mut usize) -> io::Result<()> {
    let mut git_locks = 0_usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if directory != root && error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let path = entry?.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let Some(metadata) = reconcile_shared_object_mode(&path, metadata, core, reconciled)?
            else {
                continue;
            };
            if is_core_git_lock_file(&path, &metadata, core) {
                git_locks += 1;
                continue;
            }
            reject_shared_object_node(&path, &metadata, core)?;
            if metadata.file_type().is_dir() {
                stack.push(path);
            }
        }
    }
    if git_locks > 0 {
        eprintln!("[thala] shared objects: skipped {git_locks} git lock file(s)");
    }
    Ok(())
}

/// Git 的鎖檔（`*.lock`）在 git 指令進行中會短暫出現在共用 store，例如自動維護的
/// `objects/maintenance.lock`；權限帶擁有者寫入位元（0644，`core.sharedRepository` 下是 0640），
/// 而 daemon 可能在 Core 仍在執行 git 時重新啟動。鎖檔不是 object：它由 Core 擁有、權限不超出
/// 0644 時，Core 以外的身分寫不到，檢查略過它，也不改動它。其他情形（目錄、symlink、不是 Core
/// 擁有、群組或其他人可寫、帶執行或特殊位元）不在此列，仍交給 `reject_shared_object_node`。
/// 只涵蓋進行中的鎖檔：git 把鎖檔 rename 成正式檔之後（`info/packs`、`pack/multi-pack-index`）
/// 留下的寫入位元不在此列，那由 `m5 gc-readback` 在 gc 後還原權限。
fn is_core_git_lock_file(path: &Path, metadata: &fs::Metadata, core: (u32, u32)) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        metadata.file_type().is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "lock")
            && metadata.uid() == core.0
            && metadata.gid() == core.1
            && metadata.permissions().mode() & 0o7777 & !0o644 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = (path, metadata, core);
        false
    }
}

#[cfg(unix)]
fn shared_object_modes(directory: bool) -> (u32, u32) {
    // 正規化後的權限與允許自動修正的範圍。
    if directory {
        (0o755, 0o2755)
    } else {
        (0o444, 0o444)
    }
}

/// R105-F8: Core's own Git writes follow the repository's `core.sharedRepository=0640`
/// and leave fanout directories 2750 and objects 0440. A Core-owned directory or regular
/// file whose permission bits stay within the contract (setgid allowed on directories)
/// grants no write to anyone else, so it is restored to 0755/0444. Every other node is
/// returned unchanged for `reject_shared_object_node`. `None` means the node vanished.
fn reconcile_shared_object_mode(
    path: &Path,
    metadata: fs::Metadata,
    core: (u32, u32),
    reconciled: &mut usize,
) -> io::Result<Option<fs::Metadata>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let file_type = metadata.file_type();
        if file_type.is_symlink() || !(file_type.is_dir() || file_type.is_file()) {
            return Ok(Some(metadata));
        }
        if metadata.uid() != core.0 || metadata.gid() != core.1 {
            return Ok(Some(metadata));
        }
        let (expected, allowed) = shared_object_modes(file_type.is_dir());
        let mode = metadata.permissions().mode() & 0o7777;
        if mode == expected || mode & !allowed != 0 {
            return Ok(Some(metadata));
        }
        match fs::set_permissions(path, fs::Permissions::from_mode(expected)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        *reconciled += 1;
        match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some(metadata)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, core, reconciled);
        Ok(Some(metadata))
    }
}

fn reject_shared_object_node(
    path: &Path,
    metadata: &fs::Metadata,
    core: (u32, u32),
) -> io::Result<()> {
    if metadata.file_type().is_symlink() {
        return Err(layout_error(path, "is a symlink"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != core.0 || metadata.gid() != core.1 {
            return Err(layout_error(
                path,
                &format!(
                    "owner is {}:{}, expected {}:{}",
                    metadata.uid(),
                    metadata.gid(),
                    core.0,
                    core.1
                ),
            ));
        }
        let mode = metadata.permissions().mode() & 0o7777;
        let (expected, _) = shared_object_modes(metadata.is_dir());
        if !metadata.is_dir() && !metadata.is_file() {
            return Err(layout_error(path, "is not a regular object or directory"));
        }
        if mode != expected {
            return Err(layout_error(
                path,
                &format!("object mode is {mode:04o}, expected {expected:04o}"),
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = core;
    Ok(())
}

fn ensure_dir(path: &Path, owner: Option<(u32, u32)>, mode: u32) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| layout_error(path, "has no parent"))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| layout_error(path, "has no directory name"))?;
    let mut pending = pending_directories(parent)?;
    let recorded = pending.iter().any(|entry| entry == name);
    match fs::symlink_metadata(path) {
        Ok(metadata) if !recorded => {
            return validate_existing_directory(path, &metadata, owner, mode)
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            return Err(layout_error(path, "is not a real directory"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !recorded {
                pending.push(name.to_owned());
                // Persist intent before mkdir, so a crash before chmod/chown is resumable.
                write_pending_directories(parent, &pending)?;
            }
            fs::create_dir(path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create missing directory {}: {error}",
                        path.display()
                    ),
                )
            })?;
        }
        Err(error) => return Err(error),
    }
    if let Some((uid, gid)) = owner {
        set_owner(path, uid, gid)?;
    }
    set_mode(path, mode)?;
    validate_existing_directory(path, &fs::symlink_metadata(path)?, owner, mode)?;
    sync_directory(path)?;
    sync_directory(parent)?;
    pending.retain(|entry| entry != name);
    if pending.is_empty() {
        fs::remove_file(parent.join(LAYOUT_MARKER))?;
        sync_directory(parent)?;
    } else {
        write_pending_directories(parent, &pending)?;
    }
    Ok(())
}

fn pending_directories(parent: &Path) -> io::Result<Vec<String>> {
    let marker = parent.join(LAYOUT_MARKER);
    match fs::symlink_metadata(&marker) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(layout_error(&marker, "is not a regular file"));
        }
        Ok(_) => {}
    }
    let pending: Vec<String> = serde_json::from_slice(&fs::read(&marker)?).map_err(|error| {
        layout_error(&marker, &format!("invalid initialization marker: {error}"))
    })?;
    for name in &pending {
        let mut components = Path::new(name).components();
        if !matches!(components.next(), Some(Component::Normal(_)))
            || components.next().is_some()
            || name == LAYOUT_MARKER
        {
            return Err(layout_error(
                &marker,
                "initialization marker must list directory names",
            ));
        }
    }
    Ok(pending)
}

fn write_pending_directories(parent: &Path, pending: &[String]) -> io::Result<()> {
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let temporary = parent.join(format!(
        "{LAYOUT_MARKER}.tmp-{:016x}",
        u64::from_le_bytes(random)
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        let bytes = serde_json::to_vec(pending).map_err(io::Error::other)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, parent.join(LAYOUT_MARKER))?;
        sync_directory(parent)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn validate_existing_directory(
    path: &Path,
    metadata: &fs::Metadata,
    owner: Option<(u32, u32)>,
    mode: u32,
) -> io::Result<()> {
    if !metadata.file_type().is_dir() {
        return Err(layout_error(path, "is not a real directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let actual_mode = metadata.permissions().mode() & 0o7777;
        if actual_mode != mode {
            return Err(layout_error(
                path,
                &format!("mode is {actual_mode:04o}, expected {mode:04o}"),
            ));
        }
        if let Some((uid, gid)) = owner {
            if metadata.uid() != uid || metadata.gid() != gid {
                return Err(layout_error(
                    path,
                    &format!(
                        "owner is {}:{}, expected {uid}:{gid}",
                        metadata.uid(),
                        metadata.gid()
                    ),
                ));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (owner, mode);
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

fn set_owner(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("chown")
            .arg(format!("{uid}:{gid}"))
            .arg(path)
            .status()?;
        if !status.success() {
            return Err(layout_error(path, &format!("cannot set owner {uid}:{gid}")));
        }
    }
    #[cfg(not(unix))]
    let _ = (path, uid, gid);
    Ok(())
}

fn layout_error(path: &Path, detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("root layout invalid at {}: {detail}", path.display()),
    )
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn managed_local_git_creates_worktrees_without_touching_objects() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let git = seeded_git_directory(&repo);
        fs::remove_dir(git.join("worktrees")).unwrap();
        let objects = git.join("objects");
        fs::create_dir(&objects).unwrap();
        let object = objects.join("object");
        let loose = objects.join("loose");
        fs::write(&object, b"object").unwrap();
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&object, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o777)).unwrap();
        let state = root.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": crate::config::runtime_paths_from(root.path(), root.path()),
            "repo_dir": repo, "harness_tables": [], "persona_uids": {},
            "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600, "job_timeout_secs": {},
            "gate_timeout_secs": 1, "straggler_grace_secs": 1, "kill_grace_secs": 1,
            "retention_secs": 1, "tick_interval_ms": 10, "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {}, "deployment": "local", "managed_release": true
        })).unwrap();
        config.paths.state_dir = state.to_string_lossy().into_owned();
        super::ensure_missing_with_owner(&config, Some(owner())).unwrap();
        assert_eq!(mode_of(&git.join("worktrees")), 0o755);
        assert!(git.join("worktrees/.keep/locked").is_file());
        assert_eq!(mode_of(&object), 0o644);
        assert_eq!(mode_of(&loose), 0o777);
    }

    #[test]
    fn managed_local_git_rejects_invalid_metadata_without_repair() {
        let root = tempfile::tempdir().unwrap();
        let git = seeded_git_directory(root.path());
        let refs = git.join("refs");
        fs::set_permissions(&refs, fs::Permissions::from_mode(0o775)).unwrap();
        let error = super::ensure_git_layout_with_objects(root.path(), owner(), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("refs") && error.contains("mode"));
        assert_eq!(mode_of(&refs), 0o775);
        fs::set_permissions(&refs, fs::Permissions::from_mode(0o755)).unwrap();
        let config = git.join("config");
        fs::remove_file(&config).unwrap();
        fs::create_dir(&config).unwrap();
        let error = super::ensure_git_layout_with_objects(root.path(), owner(), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("config") && error.contains("regular file"));
        assert!(fs::symlink_metadata(&config).unwrap().is_dir());
        fs::remove_dir(&config).unwrap();
        fs::write(&config, b"config").unwrap();
        let wrong_owner = (owner().0.wrapping_add(1), owner().1);
        let error = super::ensure_git_layout_with_objects(root.path(), wrong_owner, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains(".git") && error.contains("owner"));
        assert_eq!(fs::symlink_metadata(&git).unwrap().uid(), owner().0);
    }

    #[test]
    fn managed_local_state_leaves_repository_untouched() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let objects = root.path().join("repo/.git/objects");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(root.path().join("repo")).unwrap();
        seeded_git_directory(&root.path().join("repo"));
        fs::create_dir(&objects).unwrap();
        let object = objects.join("object");
        fs::write(&object, b"object").unwrap();
        let paths = [
            objects.parent().unwrap(),
            objects.as_path(),
            object.as_path(),
        ];
        let before: Vec<_> = paths
            .iter()
            .map(|path| {
                let metadata = fs::symlink_metadata(path).unwrap();
                (
                    metadata.mode(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.ino(),
                )
            })
            .collect();
        let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": crate::config::runtime_paths_from(root.path(), root.path()),
            "repo_dir": root.path().join("repo"),
            "harness_tables": [], "persona_uids": {},
            "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600, "job_timeout_secs": {},
            "gate_timeout_secs": 1, "straggler_grace_secs": 1, "kill_grace_secs": 1,
            "retention_secs": 1, "tick_interval_ms": 10, "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {},
            "deployment": "local", "managed_release": true
        }))
        .unwrap();
        config.paths.state_dir = state.to_string_lossy().into_owned();
        config.core_uid = Some(owner());
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, owner());
        super::ensure_missing_with_root(&config, true).unwrap();
        assert_eq!(mode_of(&state.join("backups")), 0o700);
        let after: Vec<_> = paths
            .iter()
            .map(|path| {
                let metadata = fs::symlink_metadata(path).unwrap();
                (
                    metadata.mode(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.ino(),
                )
            })
            .collect();
        assert_eq!(before, after);
        assert_eq!(fs::read(&object).unwrap(), b"object");
    }

    #[test]
    fn managed_local_state_validates_without_repair() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        super::ensure_managed_local_state(&state, owner()).unwrap();
        super::ensure_managed_local_state(&state, owner()).unwrap();
        let backups = state.join("backups");
        assert_eq!(mode_of(&backups), 0o700);
        fs::remove_dir(&backups).unwrap();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        let before = fs::symlink_metadata(&target).unwrap();
        std::os::unix::fs::symlink(&target, &backups).unwrap();
        let error = super::ensure_managed_local_state(&state, owner())
            .unwrap_err()
            .to_string();
        assert!(error.contains(&backups.display().to_string()));
        assert!(error.contains("real directory"));
        assert!(fs::symlink_metadata(&backups)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::symlink_metadata(&target).unwrap().mode(), before.mode());
        assert_eq!(fs::symlink_metadata(&target).unwrap().uid(), before.uid());
        fs::remove_file(&backups).unwrap();
        fs::write(&backups, b"data").unwrap();
        let before = fs::symlink_metadata(&backups).unwrap();
        assert!(super::ensure_managed_local_state(&state, owner())
            .unwrap_err()
            .to_string()
            .contains(&backups.display().to_string()));
        assert_eq!(
            fs::symlink_metadata(&backups).unwrap().mode(),
            before.mode()
        );
        assert_eq!(fs::symlink_metadata(&backups).unwrap().uid(), before.uid());
        fs::remove_file(&backups).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(super::ensure_managed_local_state(&state, owner())
            .unwrap_err()
            .to_string()
            .contains("mode"));
        assert_eq!(mode_of(&state), 0o755);
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let before = fs::symlink_metadata(&state).unwrap();
        assert!(
            super::ensure_managed_local_state(&state, (owner().0.wrapping_add(1), owner().1))
                .unwrap_err()
                .to_string()
                .contains("owner")
        );
        assert_eq!(fs::symlink_metadata(&state).unwrap().uid(), before.uid());
        assert_eq!(mode_of(&state), 0o700);
    }

    #[test]
    fn s11_6_missing_shared_pack_and_info_are_created() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("objects")).unwrap();
        super::ensure_shared_objects(root.path(), owner()).unwrap();
        assert!(root.path().join("objects/pack").is_dir());
        assert!(root.path().join("objects/info").is_dir());
    }
    #[test]
    fn s11_6_shared_objects_require_world_readable_immutable_files() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let git = root.path();
        std::fs::create_dir(git.join("objects")).unwrap();
        std::fs::write(git.join("objects/object"), b"object").unwrap();
        std::fs::set_permissions(
            git.join("objects/object"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(super::ensure_shared_objects(git, owner()).is_err());
        std::fs::set_permissions(
            git.join("objects/object"),
            std::fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        super::ensure_shared_objects(git, owner()).unwrap();
    }
    #[test]
    fn wp14c_repair_ignores_directories_not_owned_by_root_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        fs::create_dir(&cache).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o755)).unwrap();
        // Not root-owned: left for validation to judge. Under root the
        // directory is root-owned and is legitimately handed to the Core UID.
        let before = fs::metadata(&cache).unwrap().uid();
        super::repair_root_owned_directory(&cache, (12345, 12345), 0o755).unwrap();
        let after_repair = fs::metadata(&cache).unwrap().uid();
        if before != 0 {
            assert_eq!(after_repair, before);
        } else {
            assert_eq!(after_repair, 12345);
        }
        // A missing path and a symlink are never touched: the target keeps the
        // owner it has after the first repair.
        super::repair_root_owned_directory(&root.path().join("missing"), (1, 1), 0o755).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&cache, &link).unwrap();
        super::repair_root_owned_directory(&link, (12345, 12345), 0o755).unwrap();
        assert_eq!(fs::metadata(&cache).unwrap().uid(), after_repair);
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn off_contract_objects(objects: &Path) -> Vec<(String, u32)> {
        let mut found = Vec::new();
        let mut stack = vec![objects.to_path_buf()];
        while let Some(directory) = stack.pop() {
            if mode_of(&directory) != 0o755 {
                found.push((directory.display().to_string(), mode_of(&directory)));
            }
            for entry in fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    stack.push(path);
                } else if mode_of(&path) != 0o444 {
                    found.push((path.display().to_string(), mode_of(&path)));
                }
            }
        }
        found
    }

    #[test]
    fn r105_f8_core_owned_stricter_shared_objects_are_reconciled_at_startup() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path();
        for directory in ["objects", "objects/pack", "objects/info", "objects/ac"] {
            fs::create_dir(git.join(directory)).unwrap();
        }
        fs::write(git.join("objects/ac/object"), b"object").unwrap();
        fs::write(git.join("objects/pack/pack-1.pack"), b"pack").unwrap();
        // The entry nodes themselves, a fanout directory, a loose object and a pack.
        let nodes = [
            ("objects/ac/object", 0o440),
            ("objects/pack/pack-1.pack", 0o400),
            ("objects/ac", 0o2750),
            ("objects/pack", 0o2750),
            ("objects/info", 0o750),
            ("objects", 0o750),
        ];
        for (path, mode) in nodes {
            fs::set_permissions(git.join(path), fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(mode_of(&git.join(path)), mode, "fixture mode for {path}");
        }
        super::ensure_shared_objects(git, owner()).unwrap();
        assert_eq!(off_contract_objects(&git.join("objects")), Vec::new());
    }

    #[test]
    fn r105_f8_reconciliation_never_relaxes_write_bits_or_symlinks() {
        for (name, is_dir, mode) in [
            ("ac", true, 0o775),
            ("ac", true, 0o2775),
            ("ac", true, 0o757),
            ("object", false, 0o644),
            ("object", false, 0o446),
        ] {
            let root = tempfile::tempdir().unwrap();
            let objects = root.path().join("objects");
            fs::create_dir(&objects).unwrap();
            let node = objects.join(name);
            if is_dir {
                fs::create_dir(&node).unwrap();
            } else {
                fs::write(&node, b"object").unwrap();
            }
            fs::set_permissions(&node, fs::Permissions::from_mode(mode)).unwrap();
            let error = super::ensure_shared_objects(root.path(), owner()).unwrap_err();
            assert!(
                error.to_string().contains("object mode is"),
                "{mode:o}: {error}"
            );
            assert_eq!(mode_of(&node), mode, "rejected node must stay untouched");
        }
        let root = tempfile::tempdir().unwrap();
        let objects = root.path().join("objects");
        fs::create_dir(&objects).unwrap();
        fs::write(objects.join("object"), b"object").unwrap();
        fs::set_permissions(objects.join("object"), fs::Permissions::from_mode(0o440)).unwrap();
        std::os::unix::fs::symlink(objects.join("object"), objects.join("link")).unwrap();
        assert!(super::ensure_shared_objects(root.path(), owner())
            .unwrap_err()
            .to_string()
            .contains("is a symlink"));
    }

    /// Git 指令進行中會在共用 store 留下短暫的鎖檔（例如自動維護的 `maintenance.lock`），
    /// 權限帶擁有者寫入位元。它不是 object，Core 以外的身分也寫不到，啟動檢查不得因此失敗，
    /// 也不得改動它。
    #[test]
    fn m5_layout_shared_objects_skip_core_owned_git_lock_files() {
        for (relative, mode) in [
            ("maintenance.lock", 0o640),
            ("maintenance.lock", 0o644),
            ("maintenance.lock", 0o600),
            ("pack/multi-pack-index.lock", 0o640),
            ("info/commit-graphs/commit-graph-chain.lock", 0o644),
        ] {
            let root = tempfile::tempdir().unwrap();
            let objects = root.path().join("objects");
            let lock = objects.join(relative);
            fs::create_dir_all(lock.parent().unwrap()).unwrap();
            fs::write(objects.join("object"), b"object").unwrap();
            fs::set_permissions(objects.join("object"), fs::Permissions::from_mode(0o444)).unwrap();
            fs::write(&lock, b"").unwrap();
            fs::set_permissions(&lock, fs::Permissions::from_mode(mode)).unwrap();
            super::ensure_shared_objects(root.path(), owner())
                .unwrap_or_else(|error| panic!("{relative} {mode:o}: {error}"));
            assert_eq!(
                mode_of(&lock),
                mode,
                "{relative}: lock file must stay untouched"
            );
        }
    }

    /// 略過只限於「檔名以 .lock 結尾、Core 擁有、群組與其他人不可寫的一般檔案」。
    #[test]
    fn m5_layout_shared_objects_lock_skip_is_narrow() {
        // 群組或其他人可寫的鎖檔：照舊拒絕。
        for mode in [0o660, 0o646, 0o666] {
            let root = tempfile::tempdir().unwrap();
            let objects = root.path().join("objects");
            fs::create_dir(&objects).unwrap();
            let lock = objects.join("maintenance.lock");
            fs::write(&lock, b"").unwrap();
            fs::set_permissions(&lock, fs::Permissions::from_mode(mode)).unwrap();
            let error = super::ensure_shared_objects(root.path(), owner()).unwrap_err();
            assert!(
                error.to_string().contains("object mode is"),
                "{mode:o}: {error}"
            );
            assert_eq!(mode_of(&lock), mode, "rejected node must stay untouched");
        }
        // 名稱只是包含 lock、或不是以 .lock 結尾的可寫檔：照舊拒絕。
        for name in ["maintenance.lock.bak", "lock", "object.locked"] {
            let root = tempfile::tempdir().unwrap();
            let objects = root.path().join("objects");
            fs::create_dir(&objects).unwrap();
            fs::write(objects.join(name), b"").unwrap();
            fs::set_permissions(objects.join(name), fs::Permissions::from_mode(0o640)).unwrap();
            let error = super::ensure_shared_objects(root.path(), owner()).unwrap_err();
            assert!(
                error.to_string().contains("object mode is"),
                "{name}: {error}"
            );
        }
        // 鎖檔 rename 成正式檔之後不再適用：git 經鎖檔寫出的 `info/packs`、
        // `pack/multi-pack-index` 會保留寫入位元，仍然拒絕（由 gc-readback 的權限還原處理）。
        for (relative, mode) in [("info/packs", 0o644), ("pack/multi-pack-index", 0o640)] {
            let root = tempfile::tempdir().unwrap();
            let objects = root.path().join("objects");
            let node = objects.join(relative);
            fs::create_dir_all(node.parent().unwrap()).unwrap();
            fs::write(&node, b"").unwrap();
            fs::set_permissions(&node, fs::Permissions::from_mode(mode)).unwrap();
            let error = super::ensure_shared_objects(root.path(), owner()).unwrap_err();
            assert!(
                error.to_string().contains("object mode is"),
                "{relative}: {error}"
            );
        }
        // 以 .lock 結尾的目錄與 symlink：照舊拒絕。
        let root = tempfile::tempdir().unwrap();
        let objects = root.path().join("objects");
        fs::create_dir(&objects).unwrap();
        fs::create_dir(objects.join("dir.lock")).unwrap();
        fs::set_permissions(objects.join("dir.lock"), fs::Permissions::from_mode(0o775)).unwrap();
        assert!(super::ensure_shared_objects(root.path(), owner())
            .unwrap_err()
            .to_string()
            .contains("object mode is"));
        let root = tempfile::tempdir().unwrap();
        let objects = root.path().join("objects");
        fs::create_dir(&objects).unwrap();
        fs::write(objects.join("target"), b"object").unwrap();
        fs::set_permissions(objects.join("target"), fs::Permissions::from_mode(0o444)).unwrap();
        std::os::unix::fs::symlink(objects.join("target"), objects.join("link.lock")).unwrap();
        assert!(super::ensure_shared_objects(root.path(), owner())
            .unwrap_err()
            .to_string()
            .contains("is a symlink"));
    }

    #[test]
    fn r105_f8_vanished_node_is_skipped_during_reconciliation() {
        let root = tempfile::tempdir().unwrap();
        let object = root.path().join("object");
        fs::write(&object, b"object").unwrap();
        fs::set_permissions(&object, fs::Permissions::from_mode(0o440)).unwrap();
        let metadata = fs::symlink_metadata(&object).unwrap();
        fs::remove_file(&object).unwrap();
        let mut reconciled = 0;
        let result =
            super::reconcile_shared_object_mode(&object, metadata, owner(), &mut reconciled)
                .unwrap();
        assert!(result.is_none());
        assert_eq!(reconciled, 0);
    }

    #[test]
    fn r105_f8_commit_under_shared_repository_0640_passes_startup_layout() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            // 關掉 git 的自動維護：git 2.47 起它在背景執行，commit 返回後 `objects/maintenance.lock`
            // 還會存在一小段時間再消失，本測試走訪 objects 的輔助函式會撞到。鎖檔的處理另有
            // `m5_layout_shared_objects_*` 兩個測試；這裡只驗 sharedRepository 造成的 object 權限。
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("HOME", root.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "core.sharedRepository", "0640"]);
        fs::write(repo.join("file"), b"content").unwrap();
        git(&["add", "file"]);
        git(&[
            "-c",
            "user.name=thala-test",
            "-c",
            "user.email=thala-test@example.invalid",
            "commit",
            "-q",
            "-m",
            "fixture",
        ]);
        let objects = repo.join(".git/objects");
        // Precondition: Git itself produced the off-contract modes seen in F-INJ-03.
        assert!(!off_contract_objects(&objects).is_empty());
        super::ensure_shared_objects(&repo.join(".git"), owner()).unwrap();
        assert_eq!(off_contract_objects(&objects), Vec::new());
    }

    use super::{ensure_git_layout, validate_git_layout};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    fn owner() -> (u32, u32) {
        crate::platform::unix::current_uid_gid()
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_local_state_mkdir_before_permissions() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        // Interruption after mkdir but before chmod/chown. The intent is durable.
        fs::write(
            directory.path().join(super::LAYOUT_MARKER),
            b"[\"state\"]\n",
        )
        .unwrap();
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o777)).unwrap();
        super::ensure_local_state(&state, owner()).unwrap();
        assert_eq!(
            fs::metadata(&state).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(!directory.path().join(super::LAYOUT_MARKER).exists());
        super::ensure_local_state(&state, owner()).unwrap();
    }

    #[test]
    fn s17c_2_local_state_without_intent_is_not_repaired() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o777)).unwrap();
        super::ensure_local_state(&state, owner()).unwrap();
        assert_eq!(
            fs::metadata(&state).unwrap().permissions().mode() & 0o777,
            0o777
        );
    }

    fn seeded_git_directory(root: &Path) -> std::path::PathBuf {
        let git = root.join(".git");
        fs::create_dir(&git).unwrap();
        for name in ["refs", "hooks", "info", "logs", "worktrees"] {
            fs::create_dir(git.join(name)).unwrap();
            fs::set_permissions(git.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(git.join("config"), b"[core]\n").unwrap();
        fs::set_permissions(git.join("config"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        git
    }

    #[test]
    fn s17c_2_unseeded_git_volume_does_not_require_a_repository() {
        let directory = tempfile::tempdir().unwrap();
        ensure_git_layout(directory.path(), owner()).unwrap();
        assert!(!directory.path().join(".git").exists());
    }

    #[test]
    fn s17c_2_seeded_git_layout_missing_git_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let git = seeded_git_directory(directory.path());
        fs::write(directory.path().join("checkout.txt"), b"seeded checkout").unwrap();
        fs::remove_dir_all(git).unwrap();

        let error = ensure_git_layout(directory.path(), owner()).unwrap_err();
        assert!(error.to_string().contains(".git"));
        assert_eq!(
            fs::read(directory.path().join("checkout.txt")).unwrap(),
            b"seeded checkout"
        );
    }

    #[test]
    fn s17c_2_seeded_git_config_with_group_and_other_write_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let git = seeded_git_directory(directory.path());
        let config = git.join("config");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o666)).unwrap();

        let error = validate_git_layout(&git, owner(), false).unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains(".git/config"), "{detail}");
        assert!(detail.contains("mode is 0666"), "{detail}");
    }

    #[test]
    fn s17c_2_seeded_git_layout_requires_core_owned_components() {
        let directory = tempfile::tempdir().unwrap();
        let git = seeded_git_directory(directory.path());
        validate_git_layout(&git, owner(), false).unwrap();
        fs::remove_dir(git.join("hooks")).unwrap();

        let error = validate_git_layout(&git, owner(), false).unwrap_err();
        assert!(error.to_string().contains(".git/hooks"));
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_layout_mkdir_before_permissions() {
        let directory = tempfile::tempdir().unwrap();
        let git = seeded_git_directory(directory.path());
        let worktrees = git.join("worktrees");
        // Marker was persisted before mkdir; interruption left the default mode.
        fs::write(git.join(".layout-initializing.json"), b"[\"worktrees\"]\n").unwrap();
        fs::set_permissions(&worktrees, fs::Permissions::from_mode(0o777)).unwrap();

        ensure_git_layout(directory.path(), owner()).unwrap();
        validate_git_layout(&git, owner(), false).unwrap();
        assert_eq!(
            fs::metadata(worktrees).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(!git.join(".layout-initializing.json").exists());
        ensure_git_layout(directory.path(), owner()).unwrap();
    }

    #[test]
    fn s17c_2_layout_marker_does_not_authorize_repair_of_other_directories() {
        let directory = tempfile::tempdir().unwrap();
        let git = seeded_git_directory(directory.path());
        fs::write(git.join(".layout-initializing.json"), b"[\"other\"]\n").unwrap();
        fs::set_permissions(git.join("worktrees"), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(ensure_git_layout(directory.path(), owner()).is_err());
        assert_eq!(
            fs::metadata(git.join("worktrees"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o777
        );
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_backups_permissions() {
        let directory = tempfile::tempdir().unwrap();
        let backups = directory.path().join("backups");
        fs::write(
            directory.path().join(".layout-initializing.json"),
            b"[\"backups\"]",
        )
        .unwrap();
        fs::create_dir(&backups).unwrap();
        fs::set_permissions(&backups, fs::Permissions::from_mode(0o755)).unwrap();
        super::ensure_dir(&backups, Some(owner()), 0o700).unwrap();
        assert_eq!(
            fs::metadata(&backups).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(!directory.path().join(".layout-initializing.json").exists());

        // Once the marker is gone, this is an existing directory and cannot be repaired.
        fs::set_permissions(&backups, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(super::ensure_dir(&backups, Some(owner()), 0o700).is_err());
        assert_eq!(
            fs::metadata(backups).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn s17c_2_layout_marker_does_not_authorize_following_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("unrelated");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            directory.path().join(".layout-initializing.json"),
            b"[\"backups\"]",
        )
        .unwrap();
        let backups = directory.path().join("backups");
        std::os::unix::fs::symlink(&target, &backups).unwrap();
        assert!(super::ensure_dir(&backups, Some(owner()), 0o700).is_err());
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn s17c_2_worktrees_layout_survives_git_worktree_prune() {
        let directory = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(directory.path())
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success());
        let git = directory.path().join(".git");
        let _ = fs::create_dir_all(git.join("logs"));
        let _ = fs::remove_dir_all(git.join("worktrees"));

        ensure_git_layout(directory.path(), owner()).unwrap();
        validate_git_layout(&git, owner(), false).unwrap();
        assert!(git.join("worktrees").is_dir());

        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(directory.path())
            .args(["worktree", "prune"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(git.join("worktrees").is_dir());
        validate_git_layout(&git, owner(), false).unwrap();
    }
}

/// 唯讀走訪，不跟隨連結。回傳 false 可略過無法進入的目錄。
#[cfg(unix)]
fn visit_object_store(
    root: &Path,
    mut visit: impl FnMut(&Path, &fs::Metadata) -> bool,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.file_type().is_dir() {
        return Err(layout_error(root, "objects 不是一般目錄"));
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if path != root && error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if visit(&path, &metadata) && metadata.is_dir() {
            let entries = match fs::read_dir(&path) {
                Ok(entries) => entries,
                Err(error) if path != root && error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                match entry {
                    Ok(entry) => pending.push(entry.path()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(())
}

/// 同步前唯讀核對，容許 Git 產生的 2750 目錄與 0440 物件。同步後仍由 ensure_shared_objects 修正。
#[cfg(target_os = "linux")]
pub(crate) fn sync_object_violations(git_dir: &Path, core: (u32, u32)) -> io::Result<Vec<String>> {
    use std::os::unix::fs::MetadataExt;
    let mut violations = Vec::new();
    visit_object_store(&git_dir.join("objects"), |path, metadata| {
        let mode = metadata.mode() & 0o7777;
        let (expected, allowed) = shared_object_modes(metadata.is_dir());
        let inaccessible = mode & 0o400 == 0 || (metadata.is_dir() && mode & 0o100 == 0);
        let reason = if !metadata.is_dir() && !metadata.is_file() {
            "不是一般目錄或檔案".to_owned()
        } else if (metadata.uid(), metadata.gid()) != core {
            "擁有者或群組與 .git 不符".to_owned()
        } else if (inaccessible || mode & !allowed != 0)
            && !is_core_git_lock_file(path, metadata, core)
        {
            format!("目前 {mode:04o}，請設為 {expected:04o}")
        } else {
            return true;
        };
        let relative = path.strip_prefix(git_dir).expect("objects 位於 .git 下");
        violations.push(format!(
            "{:?}（{reason}）",
            Path::new(".git").join(relative)
        ));
        !inaccessible && metadata.uid() == core.0
    })?;
    violations.sort();
    Ok(violations)
}

/// 唯讀檢查 objects，回傳檢查數與完整違規清單。
#[cfg(unix)]
pub(crate) fn inspect_object_store(
    root: &Path,
    core: (u32, u32),
    container: bool,
) -> io::Result<(usize, Vec<(String, String)>)> {
    use std::os::unix::fs::MetadataExt;
    let mut checked = 0;
    let mut violations = Vec::new();
    visit_object_store(root, |path, metadata| {
        if container && is_core_git_lock_file(path, metadata, core) {
            return true;
        }
        checked += 1;
        let kind = metadata.file_type();
        let mode = metadata.mode() & 0o7777;
        let reason = if !kind.is_dir() && !kind.is_file() {
            Some("不是一般目錄或檔案")
        } else if metadata.uid() != core.0 {
            Some("擁有者不符")
        } else if mode & 0o022 != 0 {
            Some("群組或其他人可寫入")
        } else if mode & 0o400 == 0 || (kind.is_dir() && mode & 0o100 == 0) {
            Some("擁有者缺少讀取或目錄執行權限")
        } else if container && mode & !shared_object_modes(kind.is_dir()).1 != 0 {
            Some("超出容器權限範圍")
        } else {
            None
        };
        if let Some(reason) = reason {
            let relative = path.strip_prefix(root).expect("objects 子路徑");
            violations.push((
                if relative.as_os_str().is_empty() {
                    ".".into()
                } else {
                    relative.to_string_lossy().into_owned()
                },
                reason.to_owned(),
            ));
        }
        true
    })?;
    violations.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((checked, violations))
}

#[cfg(all(test, unix))]
mod post_install_facts_tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn object_store_distinguishes_deployments_and_lock_files() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let objects = root.path().join("objects");
        fs::create_dir(&objects).unwrap();
        let core = crate::platform::unix::current_uid_gid();
        for (name, mode) in [
            ("read", 0o444),
            ("group", 0o440),
            ("write", 0o644),
            ("bad", 0o646),
            ("active.lock", 0o644),
        ] {
            fs::write(objects.join(name), b"").unwrap();
            fs::set_permissions(objects.join(name), fs::Permissions::from_mode(mode)).unwrap();
        }
        fs::create_dir(objects.join("fanout")).unwrap();
        fs::set_permissions(objects.join("fanout"), fs::Permissions::from_mode(0o2750)).unwrap();
        let (_, local) = super::inspect_object_store(&objects, core, false).unwrap();
        assert_eq!(
            local.iter().map(|v| v.0.as_str()).collect::<Vec<_>>(),
            ["bad"]
        );
        let (_, container) = super::inspect_object_store(&objects, core, true).unwrap();
        assert_eq!(
            container.iter().map(|v| v.0.as_str()).collect::<Vec<_>>(),
            ["bad", "write"]
        );
        #[cfg(target_os = "linux")]
        {
            let hidden = objects.join("hidden");
            fs::create_dir(&hidden).unwrap();
            fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
            symlink(root.path(), objects.join("link")).unwrap();
            assert_eq!(
                super::sync_object_violations(root.path(), core).unwrap(),
                [
                    r#"".git/objects/bad"（目前 0646，請設為 0444）"#,
                    r#"".git/objects/hidden"（目前 0000，請設為 0755）"#,
                    r#"".git/objects/link"（不是一般目錄或檔案）"#,
                    r#"".git/objects/write"（目前 0644，請設為 0444）"#,
                ]
            );
        }
        assert_eq!(
            fs::metadata(objects.join("write"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
    }

    #[test]
    fn object_store_rejects_missing_or_symlink_root() {
        let root = tempfile::tempdir().unwrap();
        let objects = root.path().join("objects");
        let core = crate::platform::unix::current_uid_gid();
        assert!(super::inspect_object_store(&objects, core, false).is_err());
        symlink(root.path(), &objects).unwrap();
        assert!(super::inspect_object_store(&objects, core, false).is_err());
    }

    #[test]
    fn object_store_reports_permissions_without_changing_them() {
        let root = tempfile::tempdir().unwrap();
        let objects = root.path().join("objects");
        std::fs::create_dir(&objects).unwrap();
        std::fs::write(objects.join("good"), b"").unwrap();
        std::fs::set_permissions(objects.join("good"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        symlink("good", objects.join("link")).unwrap();
        let core = crate::platform::unix::current_uid_gid();
        let (_, violations) = super::inspect_object_store(&objects, core, false).unwrap();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].0, "link");
        assert_eq!(
            std::fs::metadata(objects.join("good"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
    }
}
