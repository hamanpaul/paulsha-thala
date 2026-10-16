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

    let git_dir = Path::new(&config.repo_dir).join(".git");
    require_directory(&git_dir)?;
    ensure_dir(&git_dir.join("worktrees"), core_owner, 0o755)?;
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

fn require_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "required non-bare repository directory {}: {error}",
                path.display()
            ),
        )
    })?;
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a real directory", path.display()),
        ));
    }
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
