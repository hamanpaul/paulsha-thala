//! 首次 release 種入（規格 §9.6 第 1 項）。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest as _, Sha256};
use thala_domain::digest::Digest;
use thala_domain::ids::BuildId;
use thala_domain::release::ReleaseManifestRecord;

const BUILTIN_RELEASE: &str = "/opt/thala/builtin-release";

/// Ensure the image's immutable built-in release is installed and selected when `current` is absent.
/// The return values are the image manifest and image identity used by the database seed.
pub fn seed_builtin() -> io::Result<(ReleaseManifestRecord, BuildId)> {
    seed_builtin_from(
        Path::new("/releases"),
        Path::new(BUILTIN_RELEASE),
        Some((0, 0)),
    )
}

fn seed_builtin_from(
    releases: &Path,
    builtin: &Path,
    owner: Option<(u32, u32)>,
) -> io::Result<(ReleaseManifestRecord, BuildId)> {
    let manifest_path = builtin.join("manifest.json");
    let manifest = read_regular_file(&manifest_path).and_then(|bytes| {
        serde_json::from_slice::<ReleaseManifestRecord>(&bytes).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid built-in release manifest at {}: {error}",
                    manifest_path.display()
                ),
            )
        })
    })?;
    if manifest.format_version != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "unsupported built-in release manifest version {}",
                manifest.format_version
            ),
        ));
    }
    let image_id_path = builtin.join("image-build-id");
    let image_id_text = String::from_utf8(read_regular_file(&image_id_path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let image_id = parse_build_id(image_id_text.trim())?;
    let source_binary = builtin.join("thala-core");
    let binary_bytes = read_regular_file(&source_binary)?;
    let binary_digest = Digest(Sha256::digest(&binary_bytes).into());
    if binary_digest != manifest.binary_sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "built-in thala-core digest does not match {}",
                manifest_path.display()
            ),
        ));
    }
    let expected_release = binary_digest.to_string()[..16].to_owned();
    if manifest.release.0 != expected_release {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "built-in release id must be the first 16 hex digits of thala-core sha256",
        ));
    }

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
            require_directory(&releases.join(target))?;
            return Ok((manifest, image_id));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let build_name = format!("build-{}", manifest.release.0);
    let build_path = releases.join(&build_name);
    match fs::symlink_metadata(&build_path) {
        Ok(metadata) => {
            if !metadata.file_type().is_dir()
                || read_regular_file(&build_path.join("thala-core"))? != binary_bytes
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
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            install_builtin(releases, &build_path, &source_binary, &manifest_path, owner)?;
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
        set_mode(&staging, 0o555)?;
        fs::rename(&staging, build_path)?;
        sync_directory(releases)?;
        Ok(())
    })();
    if install.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    install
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
    File::open(path)?
        .take(16 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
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
            monitor_wire: 2,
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

        let seeded = seed_builtin_from(&releases, &builtin, None).unwrap();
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
}
