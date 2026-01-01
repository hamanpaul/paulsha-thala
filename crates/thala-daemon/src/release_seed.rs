//! 首次 release 種入（規格 §9.6 第 1 項）。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest as _, Sha256};
use thala_domain::digest::Digest;
use thala_domain::ids::BuildId;
use thala_domain::release::ReleaseManifestRecord;

use std::path::PathBuf;

use crate::config::DaemonConfig;

/// builtin release 的三個路徑，全部由設定推導（唯一推導處）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuiltinPaths {
    /// `paths.release_root`：release 安裝目錄。
    pub releases: PathBuf,
    /// `<program_root>/builtin-release`：映像內的 builtin manifest 與 image-build-id。
    pub builtin: PathBuf,
    /// `<program_root>/bin/thala-core`：builtin Core 的來源。
    pub core: PathBuf,
}

pub(crate) fn builtin_paths(config: &DaemonConfig) -> BuiltinPaths {
    let program_root = Path::new(&config.paths.program_root);
    BuiltinPaths {
        releases: PathBuf::from(&config.paths.release_root),
        builtin: program_root.join("builtin-release"),
        core: program_root.join("bin/thala-core"),
    }
}

/// During initialization, install and select this image's immutable built-in release.
/// The return values are the image manifest and image identity used by the database seed.
pub fn seed_builtin(config: &DaemonConfig) -> io::Result<(ReleaseManifestRecord, BuildId)> {
    let paths = builtin_paths(config);
    let owner = builtin_owner(config)?;
    seed_builtin_from(&paths.releases, &paths.builtin, &paths.core, owner)
}

/// builtin release 的擁有者：容器與 UID 隔離（root 且 core_uid、persona_uids 齊全）為 (0, 0)；
/// 同 UID 模式為執行 UID／GID（目錄與檔案仍去除寫入位元，見 `validate_release_directory`）。
pub(crate) fn builtin_owner(config: &DaemonConfig) -> io::Result<Option<(u32, u32)>> {
    #[cfg(unix)]
    {
        Ok(Some(builtin_owner_for(
            config,
            crate::platform::unix::is_root(),
            crate::platform::unix::current_uid_gid(),
        )))
    }
    #[cfg(not(unix))]
    {
        let _ = config;
        Ok(None)
    }
}

/// 擁有者判定的純函式：`root` 與 `current` 由呼叫端傳入以便測試。
#[cfg(unix)]
pub(crate) fn builtin_owner_for(
    config: &DaemonConfig,
    root: bool,
    current: (u32, u32),
) -> (u32, u32) {
    use crate::config::DeploymentKind;
    let isolated = config.deployment == DeploymentKind::Container
        || (root && config.core_uid.is_some() && !config.persona_uids.is_empty());
    if isolated {
        (0, 0)
    } else {
        current
    }
}

/// 讀取並驗證 builtin manifest：讀不到、格式錯誤、版本不符或與 Core 自報 identity 不符
/// 一律拒絕，錯誤訊息含 manifest 路徑與原因。回傳 manifest、其路徑與 Core 的 sha256。
fn load_builtin_manifest(
    builtin: &Path,
    source_binary: &Path,
) -> io::Result<(ReleaseManifestRecord, PathBuf, Digest)> {
    let manifest_path = builtin.join("manifest.json");
    let refuse = |kind: io::ErrorKind, reason: String| {
        io::Error::new(
            kind,
            format!(
                "built-in release manifest {} refused: {reason}",
                manifest_path.display()
            ),
        )
    };
    let bytes = read_regular_file(&manifest_path)
        .map_err(|error| refuse(error.kind(), error.to_string()))?;
    let manifest = serde_json::from_slice::<ReleaseManifestRecord>(&bytes).map_err(|error| {
        refuse(
            io::ErrorKind::InvalidData,
            format!("invalid format: {error}"),
        )
    })?;
    if manifest.format_version != 1 {
        return Err(refuse(
            io::ErrorKind::InvalidData,
            format!("unsupported format_version {}", manifest.format_version),
        ));
    }
    if manifest.source_tree.is_none() {
        return Err(refuse(
            io::ErrorKind::InvalidData,
            "SourceTreeUnknown: no injected source identity; refusing installation".into(),
        ));
    }
    let binary_digest = sha256_file(source_binary)?;
    if binary_digest != manifest.binary_sha256 {
        return Err(refuse(
            io::ErrorKind::InvalidData,
            format!("binary_sha256 does not match {}", source_binary.display()),
        ));
    }
    if manifest.release.0 != binary_digest.to_string()[..16] {
        return Err(refuse(
            io::ErrorKind::InvalidData,
            "release id must be the first 16 hex digits of thala-core sha256".into(),
        ));
    }
    Ok((manifest, manifest_path, binary_digest))
}

fn seed_builtin_from(
    releases: &Path,
    builtin: &Path,
    source_binary: &Path,
    owner: Option<(u32, u32)>,
) -> io::Result<(ReleaseManifestRecord, BuildId)> {
    let (manifest, manifest_path, binary_digest) = load_builtin_manifest(builtin, source_binary)?;
    let image_id_path = builtin.join("image-build-id");
    let image_id_text = String::from_utf8(read_regular_file(&image_id_path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let image_id = parse_build_id(image_id_text.trim())?;

    let current = releases.join("current");
    match fs::symlink_metadata(&current) {
        Ok(metadata) => {
            if !metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} must be a relative symlink", current.display()),
                ));
            }
            let target = fs::read_link(&current)?;
            if target.is_absolute()
                || target.components().count() != 1
                || !target
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("build-"))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "{} must point to a relative build directory",
                        current.display()
                    ),
                ));
            }
            let target = releases.join(target);
            require_directory(&target)?;
            validate_release_directory(&target, owner)?;
            // ResumeInit may run in a replacement image. A valid old current is
            // not evidence that this image's built-in release has been installed.
            // Continue through installation and selection before returning its identity.
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let build_name = format!("build-{}", manifest.release.0);
    let build_path = releases.join(&build_name);
    match fs::symlink_metadata(&build_path) {
        Ok(metadata) => {
            if !metadata.file_type().is_dir()
                || sha256_file(&build_path.join("thala-core"))? != binary_digest
                || read_regular_file(&build_path.join("manifest.json"))?
                    != read_regular_file(&manifest_path)?
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "existing built-in release conflicts with {}",
                        build_path.display()
                    ),
                ));
            }
            validate_release_directory(&build_path, owner)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            install_builtin(releases, &build_path, source_binary, &manifest_path, owner)?;
            validate_release_directory(&build_path, owner)?;
        }
        Err(error) => return Err(error),
    }
    let temporary_link = releases.join(format!("current.tmp-{}", random_hex(8)?));
    create_relative_symlink(Path::new(&build_name), &temporary_link)?;
    if let Err(error) = fs::rename(&temporary_link, &current) {
        let _ = fs::remove_file(&temporary_link);
        return Err(error);
    }
    sync_directory(releases)?;
    Ok((manifest, image_id))
}

fn install_builtin(
    releases: &Path,
    build_path: &Path,
    source_binary: &Path,
    manifest_path: &Path,
    owner: Option<(u32, u32)>,
) -> io::Result<()> {
    let staging = releases.join(format!(".staging-{}", random_hex(8)?));
    fs::create_dir(&staging)?;
    let install = (|| {
        set_mode(&staging, 0o711)?;
        set_owner(&staging, owner)?;
        let staged_binary = staging.join("thala-core");
        fs::copy(source_binary, &staged_binary)?;
        set_mode(&staged_binary, 0o555)?;
        set_owner(&staged_binary, owner)?;
        sync_file(&staged_binary)?;
        let staged_manifest = staging.join("manifest.json");
        fs::copy(manifest_path, &staged_manifest)?;
        set_mode(&staged_manifest, 0o444)?;
        set_owner(&staged_manifest, owner)?;
        sync_file(&staged_manifest)?;
        sync_directory(&staging)?;
        let manifest: ReleaseManifestRecord =
            serde_json::from_slice(&read_regular_file(manifest_path)?).map_err(io::Error::other)?;
        publish_staged(releases, &staging, &manifest, owner)?;
        let _ = build_path;
        Ok(())
    })();
    if install.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    install
}

/// Publish an already copied/probed staging directory using the bootstrap immutable contract.
pub(crate) fn publish_staged(
    releases: &Path,
    staging: &Path,
    manifest: &ReleaseManifestRecord,
    owner: Option<(u32, u32)>,
) -> io::Result<()> {
    let binary = staging.join("thala-core");
    if manifest.source_tree.is_none()
        || manifest.format_version != 1
        || sha256_file(&binary)? != manifest.binary_sha256
        || manifest.release.0 != manifest.binary_sha256.to_string()[..16]
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid staged release identity",
        ));
    }
    let path = staging.join("manifest.json");
    if path.exists() {
        let existing: ReleaseManifestRecord =
            serde_json::from_slice(&read_regular_file(&path)?).map_err(io::Error::other)?;
        if existing != *manifest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "staged manifest differs",
            ));
        }
    } else {
        fs::write(
            &path,
            serde_json::to_vec(manifest).map_err(io::Error::other)?,
        )?;
    }
    set_mode(&binary, 0o555)?;
    set_mode(&path, 0o444)?;
    set_owner(&binary, owner)?;
    set_owner(&path, owner)?;
    set_owner(staging, owner)?;
    sync_file(&binary)?;
    sync_file(&path)?;
    sync_directory(staging)?;
    let destination = releases.join(format!("build-{}", manifest.release.0));
    if destination.exists() {
        validate_release_directory(&destination, owner)?;
        let existing: ReleaseManifestRecord =
            serde_json::from_slice(&read_regular_file(&destination.join("manifest.json"))?)
                .map_err(io::Error::other)?;
        if existing != *manifest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "existing release manifest conflicts",
            ));
        }
        return Ok(());
    }
    set_mode(staging, 0o555)?;
    fs::rename(staging, destination)?;
    sync_directory(releases)
}

pub(crate) fn verify_installed(path: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
    validate_release_directory(path, owner)
}

/// Install the image binary without selecting it; promotion owns current after initialization.
pub(crate) fn install_image(
    releases: &Path,
    builtin: &Path,
    binary: &Path,
    owner: Option<(u32, u32)>,
) -> io::Result<(ReleaseManifestRecord, BuildId)> {
    let (manifest, _, _) = load_builtin_manifest(builtin, binary)?;
    let image = parse_build_id(
        String::from_utf8(read_regular_file(&builtin.join("image-build-id"))?)
            .map_err(io::Error::other)?
            .trim(),
    )?;
    let staging = releases.join(format!(".staging-{}", random_hex(8)?));
    fs::create_dir(&staging)?;
    set_mode(&staging, 0o711)?;
    let result = (|| {
        fs::copy(binary, staging.join("thala-core"))?;
        publish_staged(releases, &staging, &manifest, owner)?;
        Ok((manifest, image))
    })();
    if staging.exists() {
        let _ = set_mode(&staging, 0o711);
        let _ = fs::remove_dir_all(staging);
    }
    result
}

fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file", path.display()),
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn sha256_file(path: &Path) -> io::Result<Digest> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file", path.display()),
        ));
    }
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(Digest(hasher.finalize().into()))
}

fn parse_build_id(value: &str) -> io::Result<BuildId> {
    let encoded = serde_json::to_string(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    serde_json::from_str::<Digest>(&encoded)
        .map(BuildId)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn require_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a real directory", path.display()),
        ));
    }
    Ok(())
}

fn validate_release_directory(path: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
    require_owned_mode(path, owner, 0o555, "release directory")?;
    for (name, mode) in [("thala-core", 0o555), ("manifest.json", 0o444)] {
        require_owned_mode(&path.join(name), owner, mode, "release file")?;
    }
    let binary = path.join("thala-core");
    let manifest_path = path.join("manifest.json");
    let manifest: ReleaseManifestRecord =
        serde_json::from_slice(&read_regular_file(&manifest_path)?).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid release manifest at {}: {error}",
                    manifest_path.display()
                ),
            )
        })?;
    let digest = sha256_file(&binary)?;
    if digest != manifest.binary_sha256
        || manifest.release.0 != digest.to_string()[..16]
        || path.file_name().and_then(|name| name.to_str())
            != Some(format!("build-{}", manifest.release.0).as_str())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "release contents do not match the immutable identity at {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn require_owned_mode(
    path: &Path,
    owner: Option<(u32, u32)>,
    mode: u32,
    kind: &str,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let is_directory = kind == "release directory";
    let right_type = if is_directory {
        metadata.file_type().is_dir()
    } else {
        metadata.file_type().is_file()
    };
    if !right_type {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular {kind}", path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let actual_mode = metadata.permissions().mode() & 0o7777;
        if actual_mode != mode {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} mode is {actual_mode:04o}, expected {mode:04o}",
                    path.display()
                ),
            ));
        }
        if owner.is_some_and(|expected| (metadata.uid(), metadata.gid()) != expected) {
            let expected = owner.expect("owner checked above");
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} owner is {}:{}, expected {}:{}",
                    path.display(),
                    metadata.uid(),
                    metadata.gid(),
                    expected.0,
                    expected.1
                ),
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = (owner, mode);
    Ok(())
}

fn random_hex(length: usize) -> io::Result<String> {
    let mut bytes = vec![0; length];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(length * 2);
    for byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(encoded)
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

fn set_owner(path: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
    if let Some((uid, gid)) = owner {
        #[cfg(unix)]
        {
            let status = std::process::Command::new("chown")
                .arg(format!("{uid}:{gid}"))
                .arg(path)
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "cannot set owner {uid}:{gid} on {}",
                    path.display()
                )));
            }
        }
        #[cfg(not(unix))]
        let _ = (path, uid, gid);
    }
    Ok(())
}

fn sync_file(path: &Path) -> io::Result<()> {
    OpenOptions::new().read(true).open(path)?.sync_all()
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(unix)]
fn create_relative_symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_relative_symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(all(test, unix))]
mod tests {
    use super::seed_builtin_from;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use sha2::{Digest as _, Sha256};
    use thala_domain::digest::Digest;
    use thala_domain::ids::BuildId;
    use thala_domain::release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord};

    #[test]
    fn s17c_2_fresh_volume_image_tree_build_id_matches_domain_and_installs() {
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::ids::{CommitId, TreeId, WorkDiffId};

        let generator = include_str!("../../../docker/Dockerfile")
            .split_once("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n")
            .unwrap()
            .1
            .split_once("\nPY")
            .unwrap()
            .0;
        for tree in ["1234567890abcdef1234567890abcdef12345678", &"ab".repeat(32)] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            fs::create_dir(root.join("bin")).unwrap();
            let binary = root.join("bin/thala-core");
            fs::write(
                &binary,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = --release-manifest ]; then printf '%s\\n' '{{\"schema_version\":6,\"daemon_protocol\":1,\"monitor_wire\":3,\"envelope_format\":1,\"terminal_contract\":1,\"stage_contract\":1}}'; exit 0; fi\nprintf '%s\\n' '{{\"build_flavor\":\"release\",\"source_tree\":\"{tree}\"}}'\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
            let daemon = root.join("bin/thala-daemon");
            fs::write(&daemon, "#!/bin/sh\nprintf '%s\\n' '{\"schema_contract\":{\"range\":{\"readable_min\":5,\"readable_max\":6,\"writable_min\":5,\"writable_max\":6,\"migrates_to\":null},\"migration_target\":6}}'\n").unwrap();
            fs::set_permissions(&daemon, fs::Permissions::from_mode(0o555)).unwrap();
            fs::write(root.join("harness-versions.json"), b"{}").unwrap();
            let output = std::process::Command::new("python3")
                .args(["-c", generator])
                .arg(root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let releases = root.join("releases");
            fs::create_dir(&releases).unwrap();
            let (manifest, _) =
                seed_builtin_from(&releases, &root.join("builtin-release"), &binary, None).unwrap();
            let expected = BuildId::of_candidate(&CandidateIdentity::Git {
                tree: TreeId::from(tree),
                base: CommitId::from("irrelevant-to-build-id"),
                work_diff: WorkDiffId::from("irrelevant-to-build-id"),
            });
            assert_eq!(manifest.source_tree, Some(expected));
            assert_eq!(
                fs::read(releases.join("current/thala-core")).unwrap(),
                fs::read(binary).unwrap()
            );
            // Restore directory write permission for tempdir cleanup.
            for path in [
                root.join("builtin-release"),
                releases.join(format!("build-{}", manifest.release.0)),
            ] {
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    fn write_builtin(directory: &Path, binary: &[u8]) -> ReleaseManifestRecord {
        fs::create_dir_all(directory).unwrap();
        let digest = Digest(Sha256::digest(binary).into());
        let manifest = ReleaseManifestRecord {
            format_version: 1,
            release: ReleaseId(digest.to_string()[..16].to_owned()),
            source_tree: Some(BuildId(Digest([1; 32]))),
            binary_sha256: digest,
            schema_version: 5,
            daemon_protocol: 1,
            monitor_wire: 3,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        fs::write(directory.join("thala-core"), binary).unwrap();
        fs::write(
            directory.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            directory.join("image-build-id"),
            format!("{}\n", "0".repeat(64)),
        )
        .unwrap();
        manifest
    }

    #[test]
    fn s17c_9_image_builtin_release_is_seeded_as_current() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin");
        let releases = directory.path().join("releases");
        fs::create_dir_all(&builtin).unwrap();
        fs::create_dir(&releases).unwrap();
        let binary = b"built-in Core fixture";
        let digest: [u8; 32] = Sha256::digest(binary).into();
        let digest = Digest(digest);
        let release_id = ReleaseId(digest.to_string()[..16].to_owned());
        let manifest = ReleaseManifestRecord {
            format_version: 1,
            release: release_id.clone(),
            source_tree: Some(BuildId(Digest([1; 32]))),
            binary_sha256: digest,
            schema_version: 5,
            daemon_protocol: 1,
            monitor_wire: 3,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        fs::write(builtin.join("thala-core"), binary).unwrap();
        fs::write(
            builtin.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            builtin.join("image-build-id"),
            format!("{}\n", "0".repeat(64)),
        )
        .unwrap();

        let seeded =
            seed_builtin_from(&releases, &builtin, &builtin.join("thala-core"), None).unwrap();
        let current = fs::read_link(releases.join("current")).unwrap();
        assert_eq!(current, Path::new(&format!("build-{}", release_id.0)));
        let installed = releases.join(current);
        assert_eq!(fs::read(installed.join("thala-core")).unwrap(), binary);
        assert_eq!(
            fs::read(installed.join("manifest.json")).unwrap(),
            serde_json::to_vec(&manifest).unwrap()
        );
        assert_eq!(
            fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
            0o555
        );
        assert_eq!(
            fs::metadata(installed.join("thala-core"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
        assert_eq!(
            fs::metadata(installed.join("manifest.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o444
        );
        assert_eq!(seeded.0, manifest);
    }

    #[test]
    fn s17c_9_builtin_core_digest_covers_binary_larger_than_sixteen_mib() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin");
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        let binary = vec![0x5a; 16 * 1024 * 1024 + 1];
        write_builtin(&builtin, &binary);

        let seeded = seed_builtin_from(&releases, &builtin, &builtin.join("thala-core"), None)
            .expect("the complete Core binary digest must match its manifest");
        let current = fs::read_link(releases.join("current")).unwrap();
        assert_eq!(
            fs::read(releases.join(current).join("thala-core")).unwrap(),
            binary
        );
        assert_eq!(
            seeded.0.binary_sha256,
            Digest(Sha256::digest(&binary).into())
        );
    }

    #[test]
    fn s17c_2_fresh_volume_core_init_then_daemon_starts_core_source_is_image_bin() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin-release");
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        let manifest = write_builtin(&builtin, b"image Core binary");
        let source = directory.path().join("thala-core");
        fs::rename(builtin.join("thala-core"), &source).unwrap();

        seed_builtin_from(&releases, &builtin, &source, None).unwrap();
        assert_eq!(
            fs::read(releases.join(format!("build-{}/thala-core", manifest.release.0))).unwrap(),
            b"image Core binary"
        );
        assert!(!builtin.join("thala-core").exists());
    }

    #[test]
    fn s17c_9_existing_release_with_mutable_permissions_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin");
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        let binary = b"built-in Core fixture";
        let manifest = write_builtin(&builtin, binary);
        let build = releases.join(format!("build-{}", manifest.release.0));
        fs::create_dir(&build).unwrap();
        fs::write(build.join("thala-core"), binary).unwrap();
        fs::write(
            build.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::set_permissions(&build, fs::Permissions::from_mode(0o777)).unwrap();
        fs::set_permissions(build.join("thala-core"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(
            build.join("manifest.json"),
            fs::Permissions::from_mode(0o444),
        )
        .unwrap();

        assert!(seed_builtin_from(&releases, &builtin, &builtin.join("thala-core"), None).is_err());
        assert!(!releases.join("current").exists());
    }

    #[test]
    fn a2builtin_paths_default_config_equals_container_literals() {
        let config = default_config("/tmp/unused");
        let paths = super::builtin_paths(&config);
        assert_eq!(paths.releases, Path::new("/releases"));
        assert_eq!(paths.builtin, Path::new("/opt/thala/builtin-release"));
        assert_eq!(paths.core, Path::new("/opt/thala/bin/thala-core"));
    }

    #[test]
    fn a2builtin_paths_follow_configured_roots() {
        let mut config = default_config("/tmp/unused");
        config.paths.program_root = "/srv/prog".into();
        config.paths.release_root = "/srv/rel".into();
        let paths = super::builtin_paths(&config);
        assert_eq!(paths.releases, Path::new("/srv/rel"));
        assert_eq!(paths.builtin, Path::new("/srv/prog/builtin-release"));
        assert_eq!(paths.core, Path::new("/srv/prog/bin/thala-core"));
    }

    fn default_config(root: &str) -> crate::config::DaemonConfig {
        serde_json::from_value(serde_json::json!({"paths":{"state_dir":root,"state_db":format!("{root}/state.db"),"runtime_root":root,"worktree_root":root,"isolation_root":root,"job_home_root":root,"skill_mount_root":root,"skills_root":root,"skill_cache_root":root,"credential_source_home":root,"monitor_endpoint":root},"repo_dir":root,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":1,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{}})).unwrap()
    }

    #[test]
    fn a2builtin_missing_manifest_is_refused_with_path_by_seed_and_install() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin");
        let releases = directory.path().join("releases");
        fs::create_dir_all(&builtin).unwrap();
        fs::create_dir(&releases).unwrap();
        fs::write(builtin.join("thala-core"), b"core").unwrap();
        let manifest_path = builtin.join("manifest.json");
        let core = builtin.join("thala-core");
        let seed = seed_builtin_from(&releases, &builtin, &core, None).unwrap_err();
        let install = super::install_image(&releases, &builtin, &core, None).unwrap_err();
        for error in [seed, install] {
            assert!(
                error
                    .to_string()
                    .contains(&manifest_path.display().to_string()),
                "{error}"
            );
        }
        assert!(!releases.join("current").exists());
    }

    #[test]
    fn a2builtin_identity_mismatch_is_refused_with_path_by_seed_and_install() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin");
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        write_builtin(&builtin, b"built-in Core fixture");
        // Core 與 manifest 記錄的 sha256 不符。
        let core = directory.path().join("other-core");
        fs::write(&core, b"a different Core").unwrap();
        let manifest_path = builtin.join("manifest.json");
        let seed = seed_builtin_from(&releases, &builtin, &core, None).unwrap_err();
        let install = super::install_image(&releases, &builtin, &core, None).unwrap_err();
        for error in [seed, install] {
            let text = error.to_string();
            assert!(
                text.contains(&manifest_path.display().to_string()),
                "{text}"
            );
            assert!(text.contains("binary_sha256"), "{text}");
        }
        // 格式錯誤同樣拒絕並指出路徑。
        fs::write(&manifest_path, b"{not json").unwrap();
        let error = seed_builtin_from(&releases, &builtin, &core, None).unwrap_err();
        assert!(error
            .to_string()
            .contains(&manifest_path.display().to_string()));
    }

    #[test]
    fn s17c_9_existing_current_release_with_invalid_permissions_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let builtin = directory.path().join("builtin");
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        let manifest = write_builtin(&builtin, b"built-in Core fixture");
        let build_name = format!("build-{}", manifest.release.0);
        let build = releases.join(&build_name);
        fs::create_dir(&build).unwrap();
        fs::write(build.join("thala-core"), b"not executable").unwrap();
        fs::write(build.join("manifest.json"), b"{}").unwrap();
        fs::set_permissions(&build, fs::Permissions::from_mode(0o777)).unwrap();
        std::os::unix::fs::symlink(&build_name, releases.join("current")).unwrap();

        assert!(seed_builtin_from(&releases, &builtin, &builtin.join("thala-core"), None).is_err());
    }

    #[test]
    fn s17c_2_init_crash_points_converge_with_intake_closed_image_changes_before_supplement() {
        let directory = tempfile::tempdir().unwrap();
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        let image_a = directory.path().join("image-a");
        let image_b = directory.path().join("image-b");
        let manifest_a = write_builtin(&image_a, b"Core image A");
        let manifest_b = write_builtin(&image_b, b"Core image B");
        seed_builtin_from(&releases, &image_a, &image_a.join("thala-core"), None).unwrap();

        // Core --init committed, but the daemon died before supplementing the DB.
        // The replacement image must be installed and selected before it can be adopted.
        for _ in 0..2 {
            let (manifest, _) =
                seed_builtin_from(&releases, &image_b, &image_b.join("thala-core"), None).unwrap();
            assert_eq!(manifest, manifest_b);
            let current = fs::read_link(releases.join("current")).unwrap();
            assert_eq!(
                current,
                Path::new(&format!("build-{}", manifest_b.release.0))
            );
            assert_eq!(
                fs::read(releases.join(current).join("thala-core")).unwrap(),
                b"Core image B"
            );
        }
        assert!(releases
            .join(format!("build-{}", manifest_a.release.0))
            .is_dir());
    }

    #[test]
    fn s17c_9_builtin_release_without_source_tree_is_not_installed() {
        let directory = tempfile::tempdir().unwrap();
        let releases = directory.path().join("releases");
        fs::create_dir(&releases).unwrap();
        let builtin = directory.path().join("builtin");
        let mut manifest = write_builtin(&builtin, b"unknown source Core");
        manifest.source_tree = None;
        fs::write(
            builtin.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        assert!(seed_builtin_from(&releases, &builtin, &builtin.join("thala-core"), None).is_err());
        assert_eq!(fs::read_dir(&releases).unwrap().count(), 0);
    }
}
