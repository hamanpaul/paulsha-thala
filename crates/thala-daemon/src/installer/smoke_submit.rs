use super::host::{atomic_json, checked_path, io_error, nonce};
use super::InstallerError;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub struct PreparedSmokeSubmitRecord {
    pub path: PathBuf,
    pub sha256: String,
}

fn read_file(path: &Path) -> Result<Vec<u8>, InstallerError> {
    checked_path(path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() || metadata.mode() & 0o7777 != 0o600 {
        return Err(InstallerError::Adapter(
            "smoke 提交檔案必須為 mode 0600 的一般檔案".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io_error)?;
    Ok(bytes)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub use PreparedSmokeSubmitRecord as PreparedSmokeSubmit;

pub fn prepare_smoke_submit(
    state: &Path,
    repo_id: &str,
    claim: &str,
    same_uid_opt_in: bool,
) -> Result<PreparedSmokeSubmit, InstallerError> {
    let record = crate::cli::smoke_submit_record(repo_id, claim, same_uid_opt_in)
        .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
    crate::cli::validate_submit_record(&record)
        .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
    let mut expected = serde_json::to_vec_pretty(&record).map_err(io_error)?;
    expected.push(b'\n');
    let path = state.join("smoke-submit.json");
    checked_path(&path)?;
    fs::create_dir_all(state).map_err(io_error)?;
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let temporary = state.join(format!(".smoke-submit-{}.json", nonce()));
            atomic_json(&temporary, &record)?;
            let result = fs::hard_link(&temporary, &path);
            let _ = fs::remove_file(&temporary);
            match result {
                Ok(()) => {
                    std::fs::File::open(state)
                        .and_then(|f| f.sync_all())
                        .map_err(io_error)?;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(io_error(e)),
            }
        }
        Err(e) => return Err(io_error(e)),
        Ok(_) => (),
    }
    let bytes = read_file(&path)?;
    if bytes != expected {
        return Err(InstallerError::Adapter(
            "smoke 提交內容與既有檔案不符".into(),
        ));
    }
    Ok(PreparedSmokeSubmitRecord {
        path,
        sha256: digest(&bytes),
    })
}

pub fn verify_smoke_submit(state: &Path, expected_sha256: &str) -> Result<PathBuf, InstallerError> {
    let path = state.join("smoke-submit.json");
    if digest(&read_file(&path)?) != expected_sha256 {
        return Err(InstallerError::Adapter("smoke 提交內容 digest 不符".into()));
    }
    Ok(path)
}
