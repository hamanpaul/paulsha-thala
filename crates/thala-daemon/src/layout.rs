//! Create only the missing directories required before the daemon opens its store.

use std::fs;
use std::io;
use std::path::Path;

use crate::config::{DaemonConfig, DeploymentKind};

/// Startup step 4 (§5.2): retain the non-bare repository layout selected by O-24.
pub fn ensure_missing(config: &DaemonConfig) -> io::Result<()> {
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    let core = config.core_uid.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "container Core UID is required")
    })?;
    ensure_container_layout(config, core)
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
        &config.paths.skill_cache_root,
        &config.paths.candidate_test_root,
        &config.paths.job_tmp_root,
        &config.paths.attempt_objects_root,
        &config.paths.release_probe_root,
    ] {
        ensure_dir(Path::new(path), root_owner, 0o755)?;
    }

    ensure_git_layout(Path::new(&config.repo_dir), core)?;
    Ok(())
}

fn ensure_git_layout(repo: &Path, core: (u32, u32)) -> io::Result<()> {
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
    ensure_dir(&git_dir.join("worktrees"), Some(core), 0o755)?;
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

fn ensure_dir(path: &Path, owner: Option<(u32, u32)>, mode: u32) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => validate_existing_directory(path, &metadata, owner, mode),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create missing directory {}: {error}",
                        path.display()
                    ),
                )
            })?;
            set_mode(path, mode)?;
            if let Some((uid, gid)) = owner {
                set_owner(path, uid, gid)?;
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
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
    use super::{ensure_git_layout, validate_git_layout};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    fn owner() -> (u32, u32) {
        let metadata = fs::metadata(".").unwrap();
        (metadata.uid(), metadata.gid())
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
}
