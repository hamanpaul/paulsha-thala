//! 憑證 host 來源與 tmpfs 快取（規格 §6.2、§8.4、D-3）。WP0b：快取 API 簽名凍結，實作屬 WP5。

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// A discovery task copies all of its declared credentials while holding one read lease. A
/// synchronizer holds the writer lease across the replacement, so a task receives either the
/// previous complete cache or the next complete cache, never a partially rebuilt directory.
static CACHE_GENERATION_LOCK: OnceLock<RwLock<()>> = OnceLock::new();

fn cache_generation_lock() -> &'static RwLock<()> {
    CACHE_GENERATION_LOCK.get_or_init(|| RwLock::new(()))
}

/// 啟動序列第 7 步（§5.2）。tmpfs 快取不具持久性，因此每次啟動都從來源重建。
pub fn initial_sync(source_dir: &Path, cache_dir: &Path) -> io::Result<()> {
    sync_from_source(source_dir, cache_dir)
}

/// 非受管 Local 沿用 M3 的 HOME 來源，只複製宣告的憑證。
/// 受管部署（Container 或 managed_release 為真的 Local）使用專用來源。
pub fn sync_config(config: &crate::config::DaemonConfig) -> io::Result<()> {
    let source = Path::new(&config.paths.credential_source_dir);
    let cache = Path::new(&config.paths.credential_cache_dir);
    if config.seeds_builtin_release() {
        #[cfg(unix)]
        let is_root = crate::platform::unix::is_root();
        #[cfg(not(unix))]
        let is_root = false;
        check_same_uid_credential_source(
            config.deployment,
            config.managed_release,
            is_root,
            source,
        )?;
        return initial_sync(source, cache);
    }
    sync_generation(source, cache, |staging| {
        for file in config
            .harness_tables
            .iter()
            .flat_map(|table| &table.credential_files)
        {
            let relative = relative_path(file)?;
            let path = source.join(&relative);
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
                Ok(_) => {}
            }
            let destination = staging.join(relative);
            if let Some(parent) = destination.parent() {
                create_private_dir(parent)?;
            }
            copy_regular_file(&path, &destination)?;
        }
        Ok(())
    })
}

fn check_same_uid_credential_source(
    deployment: crate::config::DeploymentKind,
    managed: bool,
    is_root: bool,
    source: &Path,
) -> io::Result<()> {
    if deployment != crate::config::DeploymentKind::Local || !managed || is_root {
        return Ok(());
    }
    match fs::symlink_metadata(source.join("jev")) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "判斷金鑰不得交給同 UID job；請自憑證來源移除 jev/ 後重啟",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// A poll that cannot even fingerprint its source must also revoke the published generation.
pub(crate) fn revoke_cache(cache_dir: &Path) -> io::Result<()> {
    let _lease = cache_generation_lock()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    clear_cache(cache_dir)?;
    // Revocation publishes a complete empty HOME source, not a partial failed copy. Discovery
    // must still run its free login command without the revoked credentials; an absent cache
    // would prevent that command and leave a previous logged-in snapshot in place. The caller
    // separately preserves the source failure in credential-poll freshness.
    create_private_dir(cache_dir)
}

/// 受管部署的來源使用 §3.3 名稱；指令表描述 HOME 中的路徑。
pub(crate) fn credential_home_path(relative: &Path) -> PathBuf {
    for (source, destination) in [
        ("codex", ".codex"),
        ("claude", ".claude"),
        ("gemini", ".gemini"),
    ] {
        if let Ok(suffix) = relative.strip_prefix(source) {
            return if suffix.as_os_str().is_empty() {
                PathBuf::from(destination)
            } else {
                Path::new(destination).join(suffix)
            };
        }
    }
    relative.to_path_buf()
}

pub fn missing_config_source_files(
    config: &crate::config::DaemonConfig,
    files: &[String],
) -> Vec<String> {
    let source = Path::new(&config.paths.credential_source_dir);
    files
        .iter()
        .filter(|file| {
            let Ok(mut relative) = relative_path(file) else {
                return true;
            };
            if config.seeds_builtin_release() {
                for (home, source) in [
                    (".codex", "codex"),
                    (".claude", "claude"),
                    (".gemini", "gemini"),
                ] {
                    if let Ok(suffix) = relative.strip_prefix(home) {
                        relative = Path::new(source).join(suffix);
                        break;
                    }
                }
            }
            !fs::symlink_metadata(source.join(relative))
                .is_ok_and(|metadata| metadata.file_type().is_file())
        })
        .cloned()
        .collect()
}

/// 快取檔路徑（`<cache_dir>/<name>`）。
pub fn cache_file(cache_dir: &Path, name: &str) -> PathBuf {
    cache_dir.join(name)
}

/// 讀取快取內容；不存在回 `None`。
pub fn read_cached(cache_dir: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let _lease = cache_generation_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let relative = relative_path(name)?;
    let path = cache_dir.join(relative);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() => fs::read(path).map(Some),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential cache entry is not a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Return declared credential paths that are absent or unsafe in the host source directory.
/// Callers use the paths only to attribute a doctor entry; credential bytes are never read here.
pub fn missing_source_files(source_dir: &Path, files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|file| {
            let Ok(relative) = relative_path(file) else {
                return true;
            };
            !fs::symlink_metadata(source_dir.join(relative))
                .is_ok_and(|metadata| metadata.file_type().is_file())
        })
        .cloned()
        .collect()
}

/// 由 host 來源目錄同步到快取（新增、變更、刪除）。來源讀取失敗時不保留舊憑證。
pub fn sync_from_source(source_dir: &Path, cache_dir: &Path) -> io::Result<()> {
    sync_generation(source_dir, cache_dir, |staging| {
        copy_tree(source_dir, source_dir, staging)
    })
}

fn sync_generation(
    source_dir: &Path,
    cache_dir: &Path,
    copy: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let _lease = cache_generation_lock()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let parent = cache_dir.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential cache needs a parent",
        )
    })?;
    fs::create_dir_all(parent)?;
    let staging = temporary_sibling(cache_dir)?;
    create_private_dir(&staging)?;
    let result = (|| {
        match fs::symlink_metadata(source_dir) {
            Ok(metadata) if metadata.file_type().is_dir() => copy(&staging)?,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential source is not a directory",
                ))
            }
            // An absent source publishes a complete empty generation: explicit revocation.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        clear_cache(cache_dir)?;
        fs::rename(&staging, cache_dir)
    })();
    if result.is_err() {
        // A failed refresh revokes the old cache, rather than serving stale secrets or publishing
        // the partial staging directory as a successful generation.
        let _ = clear_cache(cache_dir);
        let _ = clear_cache(&staging);
    }
    result
}

/// Copy only a harness's declared files from the tmpfs cache into a disposable discovery HOME.
/// This stays crate-private because launch-time grants are owned by WP8.
pub(crate) fn copy_cached_files(
    cache_dir: &Path,
    destination_root: &Path,
    files: &[String],
) -> io::Result<()> {
    let _lease = cache_generation_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let metadata = fs::symlink_metadata(cache_dir)?;
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential cache generation is unavailable",
        ));
    }
    for file in files {
        let relative = relative_path(file)?;
        let source = cache_dir.join(&relative);
        let metadata = match fs::symlink_metadata(&source) {
            Ok(metadata) if metadata.file_type().is_file() => metadata,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential cache entry is not a regular file",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let _ = metadata;
        let destination = destination_root.join(relative);
        if let Some(parent) = destination.parent() {
            create_private_dir(parent)?;
        }
        copy_regular_file(&source, &destination)?;
    }
    Ok(())
}

/// 在同一快取世代中選取並複製 launch 所需的憑證。
pub(crate) fn copy_cached_credentials(
    cache: &Path,
    home: &Path,
    files: &[String],
    include_workspace: bool,
    job: thala_domain::job::JobRef,
    owner: Option<(u32, u32)>,
) -> io::Result<Vec<thala_domain::projection::DoctorEntry>> {
    let _guard = cache_generation_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut selected = files.to_vec();
    if include_workspace && cache.join("pi/workspace-id").is_file() {
        selected.push("pi/workspace-id".into());
    }
    crate::skills::copy_credentials(cache, home, &selected, job, owner)
}

fn clear_cache(cache_dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(cache_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => fs::remove_dir_all(cache_dir),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential cache root is not a real directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn copy_tree(source_root: &Path, source: &Path, destination_root: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(source)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let source_path = entry.path();
        let metadata = fs::symlink_metadata(&source_path)?;
        let relative = source_path.strip_prefix(source_root).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "credential source escaped its root",
            )
        })?;
        let destination = destination_root.join(credential_home_path(relative));
        if metadata.file_type().is_dir() {
            create_private_dir(&destination)?;
            copy_tree(source_root, &source_path, destination_root)?;
        } else if metadata.file_type().is_file() {
            if let Some(parent) = destination.parent() {
                create_private_dir(parent)?;
            }
            copy_regular_file(&source_path, &destination)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "credential source contains a non-regular entry",
            ));
        }
    }
    Ok(())
}

fn copy_regular_file(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential source entry is not a regular file",
        ));
    }
    let mut input = fs::File::open(source)?;
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    let temporary = temporary_sibling(destination)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    output.write_all(&bytes)?;
    output.sync_all()?;
    set_private_file_mode(&temporary)?;
    fs::rename(temporary, destination)
}

fn temporary_sibling(destination: &Path) -> io::Result<PathBuf> {
    let parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential destination has no parent",
        )
    })?;
    let file_name = destination.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential destination has no file name",
        )
    })?;
    for sequence in 0..1024_u32 {
        let candidate = parent.join(format!(
            ".{}.thala-cred-{sequence}",
            file_name.to_string_lossy()
        ));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a temporary credential cache file",
    ))
}

fn relative_path(value: &str) -> io::Result<PathBuf> {
    let path = Path::new(value);
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential path must be a relative path below its root",
        ));
    }
    Ok(path.to_path_buf())
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    set_private_dir_mode(path)
}

#[cfg(unix)]
fn set_private_dir_mode(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_private_dir_mode(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_private_file_mode(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_private_file_mode(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        cache_generation_lock, copy_cached_files, missing_source_files, read_cached,
        sync_from_source,
    };
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn same_uid_managed_rejects_jev_before_copy() {
        use crate::config::DeploymentKind;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("jev")).unwrap();
        fs::write(source.join("jev/key"), b"synthetic").unwrap();
        let error =
            super::check_same_uid_credential_source(DeploymentKind::Local, true, false, &source)
                .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("jev"));
        assert!(error.to_string().contains("同 UID"));
        for (deployment, managed, root) in [
            (DeploymentKind::Container, true, false),
            (DeploymentKind::Local, false, false),
            (DeploymentKind::Local, true, true),
        ] {
            super::check_same_uid_credential_source(deployment, managed, root, &source).unwrap();
        }
        fs::remove_dir_all(source.join("jev")).unwrap();
        super::check_same_uid_credential_source(DeploymentKind::Local, true, false, &source)
            .unwrap();
        fs::write(source.join("jev"), b"synthetic").unwrap();
        assert_eq!(
            super::check_same_uid_credential_source(DeploymentKind::Local, true, false, &source)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        fs::remove_file(source.join("jev")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(source.join("missing"), source.join("jev")).unwrap();
            assert_eq!(
                super::check_same_uid_credential_source(
                    DeploymentKind::Local,
                    true,
                    false,
                    &source
                )
                .unwrap_err()
                .kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn same_uid_sync_rejects_before_changing_cache() {
        if crate::platform::unix::is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("source");
        let cache = root.join("cache");
        fs::create_dir_all(source.join("jev")).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(source.join("jev/key"), b"synthetic").unwrap();
        fs::write(source.join("other"), b"new").unwrap();
        fs::write(cache.join("existing"), b"old").unwrap();
        let mut paths = crate::config::runtime_paths_from(&source, root);
        paths.credential_source_dir = source.to_string_lossy().into_owned();
        paths.credential_cache_dir = cache.to_string_lossy().into_owned();
        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": paths, "repo_dir": root, "harness_tables": tables,
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
            "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {}
        }))
        .unwrap();
        config.managed_release = true;
        let error = super::sync_config(&config).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(cache.join("existing")).unwrap(), b"old");
        assert!(!cache.join("other").exists());
        assert!(!cache.join("jev").exists());
        fs::remove_dir_all(source.join("jev")).unwrap();
        fs::write(source.join("jev"), b"synthetic").unwrap();
        assert_eq!(
            super::sync_config(&config).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(cache.join("existing")).unwrap(), b"old");
        fs::remove_file(source.join("jev")).unwrap();
        std::os::unix::fs::symlink(source.join("absent"), source.join("jev")).unwrap();
        assert_eq!(
            super::sync_config(&config).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(cache.join("existing")).unwrap(), b"old");
        fs::remove_file(source.join("jev")).unwrap();
        super::sync_config(&config).unwrap();
        assert_eq!(fs::read(cache.join("other")).unwrap(), b"new");
        fs::create_dir(source.join("jev")).unwrap();
        fs::write(source.join("jev/key"), b"synthetic").unwrap();
        config.deployment = crate::config::DeploymentKind::Container;
        super::sync_config(&config).unwrap();
        assert!(cache.join("jev/key").is_file());
        config.deployment = crate::config::DeploymentKind::Local;
        config.managed_release = false;
        super::sync_config(&config).unwrap();
        assert!(!cache.join("jev").exists());
    }

    #[test]
    fn launch_copy_waits_for_complete_generation() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        let home = temp.path().join("job");
        fs::create_dir_all(cache.join("pi")).unwrap();
        fs::write(cache.join("pi/key"), b"first").unwrap();
        let guard = cache_generation_lock()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let cache_copy = cache.clone();
        let home_copy = home.clone();
        let reader = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let result = super::copy_cached_credentials(
                &cache_copy,
                &home_copy,
                &["pi/key".into()],
                true,
                thala_domain::job::JobRef {
                    job: "job-test".into(),
                    attempt: 1,
                },
                None,
            );
            done_tx.send(result).unwrap();
        });
        started_rx.recv().unwrap();
        assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
        fs::write(cache.join("pi/workspace-id"), b"second").unwrap();
        drop(guard);
        assert!(done_rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap()
            .unwrap()
            .is_empty());
        reader.join().unwrap();
        assert_eq!(fs::read(home.join("pi/key")).unwrap(), b"first");
        assert_eq!(fs::read(home.join("pi/workspace-id")).unwrap(), b"second");
    }

    #[test]
    fn launch_cache_reports_missing_and_omits_absent_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        let home = temp.path().join("job");
        fs::create_dir_all(&cache).unwrap();
        let job = thala_domain::job::JobRef {
            job: "job-test".into(),
            attempt: 1,
        };
        let doctor =
            super::copy_cached_credentials(&cache, &home, &["pi/key".into()], true, job, None)
                .unwrap();
        assert_eq!(doctor.len(), 1);
        assert_eq!(
            doctor[0].kind,
            thala_domain::projection::DoctorKind::CredentialNotCopied
        );
        assert!(!home.join("pi/workspace-id").exists());
    }

    #[test]
    fn managed_local_dedicated_source_and_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("source");
        let cache = root.join("cache");
        fs::create_dir_all(&source).unwrap();
        let mut paths = crate::config::runtime_paths_from(&source, root);
        paths.credential_source_dir = source.to_string_lossy().into_owned();
        paths.credential_cache_dir = cache.to_string_lossy().into_owned();
        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": paths, "repo_dir": root, "harness_tables": tables,
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 2, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 3600, "tick_interval_ms": 10,
            "worktree_capacity": 2, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {}
        }))
        .unwrap();
        let pairs = [
            ("codex/auth.json", ".codex/auth.json"),
            ("claude/.credentials.json", ".claude/.credentials.json"),
            (
                "gemini/antigravity-cli/antigravity-oauth-token",
                ".gemini/antigravity-cli/antigravity-oauth-token",
            ),
            ("pi/key", "pi/key"),
            ("pi/vertex-key", "pi/vertex-key"),
            ("pi/workspace-id", "pi/workspace-id"),
            ("copilot/token", "copilot/token"),
        ];
        for (from, _) in pairs {
            let path = source.join(from);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"synthetic").unwrap();
        }
        config.managed_release = true;
        super::sync_config(&config).unwrap();
        let names: Vec<String> = pairs.iter().map(|(_, to)| (*to).into()).collect();
        let destination = root.join("delivery");
        copy_cached_files(&cache, &destination, &names).unwrap();
        for name in &names {
            assert!(destination.join(name).is_file());
        }
        assert!(
            super::missing_config_source_files(&config, &[".codex/auth.json".into()]).is_empty()
        );
        fs::remove_file(source.join("codex/auth.json")).unwrap();
        fs::create_dir_all(source.join(".codex")).unwrap();
        fs::write(source.join(".codex/auth.json"), b"synthetic").unwrap();
        assert_eq!(
            super::missing_config_source_files(&config, &[".codex/auth.json".into()]).len(),
            1
        );
        config.managed_release = false;
        super::sync_config(&config).unwrap();
        assert!(cache.join(".codex/auth.json").is_file());
        assert!(!cache.join("pi/vertex-key").exists());
        assert!(
            super::missing_config_source_files(&config, &[".codex/auth.json".into()]).is_empty()
        );
    }

    #[test]
    fn s11_12_credential_dir_rename_replace_detected() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("codex.json"), b"first").unwrap();

        sync_from_source(&source, &cache).unwrap();
        assert_eq!(
            read_cached(&cache, "codex.json").unwrap(),
            Some(b"first".to_vec())
        );

        let replacement = source.join("codex.next");
        fs::write(&replacement, b"second").unwrap();
        fs::rename(replacement, source.join("codex.json")).unwrap();

        sync_from_source(&source, &cache).unwrap();
        assert_eq!(
            read_cached(&cache, "codex.json").unwrap(),
            Some(b"second".to_vec())
        );
    }

    #[test]
    fn s11_12_periodic_discovery_reflects_credential_removal_without_launch() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("claude.json"), b"present").unwrap();
        sync_from_source(&source, &cache).unwrap();
        assert_eq!(
            read_cached(&cache, "claude.json").unwrap(),
            Some(b"present".to_vec())
        );

        fs::remove_file(source.join("claude.json")).unwrap();
        sync_from_source(&source, &cache).unwrap();

        assert_eq!(read_cached(&cache, "claude.json").unwrap(), None);
    }

    #[test]
    fn s11_12_missing_single_harness_credential_is_reported_with_a_present_parent() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("claude.json"), b"present").unwrap();
        let files = vec!["codex.json".to_owned(), "claude.json".to_owned()];

        assert_eq!(missing_source_files(&source, &files), vec!["codex.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn s11_12_failed_credential_generation_is_not_published() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("a"), b"first").unwrap();
        fs::write(source.join("b"), b"second").unwrap();
        sync_from_source(&source, &cache).unwrap();
        fs::remove_file(source.join("b")).unwrap();
        symlink("missing", source.join("b")).unwrap();
        assert!(sync_from_source(&source, &cache).is_err());
        assert!(
            copy_cached_files(
                &cache,
                &directory.path().join("home"),
                &["a".into(), "b".into()]
            )
            .is_err(),
            "a partial failed generation was readable"
        );
        fs::remove_file(source.join("b")).unwrap();
        sync_from_source(&source, &cache).unwrap();
        assert_eq!(read_cached(&cache, "b").unwrap(), None);
    }

    #[test]
    fn s11_12_source_unlinked_mid_copy_revokes_failed_generation() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("a"), b"first").unwrap();
        fs::write(source.join("b"), b"second").unwrap();
        sync_from_source(&source, &cache).unwrap();
        let error = super::sync_generation(&source, &cache, |staging| {
            super::copy_regular_file(&source.join("a"), &staging.join("a"))?;
            fs::remove_file(source.join("b"))?;
            super::copy_regular_file(&source.join("b"), &staging.join("b"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(copy_cached_files(
            &cache,
            &directory.path().join("home"),
            &["a".into(), "b".into()]
        )
        .is_err());
        assert!(!cache.exists(), "failed generation survived");
        sync_from_source(&source, &cache).unwrap();
        assert_eq!(read_cached(&cache, "a").unwrap(), Some(b"first".to_vec()));
        assert_eq!(read_cached(&cache, "b").unwrap(), None);
    }

    #[test]
    fn s11_12_discovery_copy_waits_for_a_complete_credential_generation() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        let destination = directory.path().join("discovery-home");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("codex.json"), b"codex-1").unwrap();
        fs::write(source.join("claude.json"), b"claude-1").unwrap();
        sync_from_source(&source, &cache).unwrap();

        // The test plays the synchronizer: it holds the writer lease across a replacement and
        // publishes generation 2 only after the reader has been started. The oracle is the
        // event order seen in the copied bytes, not a wall-clock bound: a reader that copied
        // without waiting for the lease observes generation 1 or the partial cache (codex-2
        // without claude), while a reader that waited observes only complete generation 2.
        // A poisoned lease (a panic elsewhere) is recovered, as the production paths do.
        let lease = cache_generation_lock()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Partial replacement: generation 2 is half written when the reader starts.
        fs::write(cache.join("codex.json"), b"codex-2").unwrap();
        fs::remove_file(cache.join("claude.json")).unwrap();
        let (started_at, started) = mpsc::channel();
        let (finished_at, finished) = mpsc::channel();
        let cache_for_reader = cache.clone();
        let destination_for_reader = destination.clone();
        let reader = std::thread::spawn(move || {
            started_at.send(()).unwrap();
            let result = copy_cached_files(
                &cache_for_reader,
                &destination_for_reader,
                &["codex.json".to_owned(), "claude.json".to_owned()],
            );
            finished_at.send(result).unwrap();
        });
        started.recv().unwrap();
        // While the writer lease is held the reader cannot finish. This window only gives a
        // non-waiting reader time to observe the partial cache; it can never fail a correct
        // reader, because a correct reader has nothing to send until the lease is dropped.
        assert!(
            finished.recv_timeout(Duration::from_millis(100)).is_err(),
            "discovery copied credentials while a generation was being replaced"
        );
        fs::write(cache.join("claude.json"), b"claude-2").unwrap();
        drop(lease);
        // Watchdog only: the result above is ordered by the lease, so this bound is not an
        // oracle. Other tests' synchronizers may take the writer lease (with fsync) before
        // this reader under load.
        finished
            .recv_timeout(Duration::from_secs(60))
            .expect("discovery copy did not finish after the generation was published")
            .unwrap();
        reader.join().unwrap();

        assert_eq!(
            fs::read(destination.join("codex.json")).unwrap(),
            b"codex-2"
        );
        assert_eq!(
            fs::read(destination.join("claude.json")).unwrap(),
            b"claude-2"
        );
    }
}
