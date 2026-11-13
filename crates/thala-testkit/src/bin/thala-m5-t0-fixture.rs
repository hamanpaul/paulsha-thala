//! ci-test only: T0 fake raw observation material, store seeding and readback.
//! No default DB/config path. All state must be explicitly provided by the disposable run.

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use thala_testkit::m5_t0_readiness::{material, readback, seed};

const USAGE: &str = "usage: thala-m5-t0-fixture material --config FILE | seed-readiness --db FILE < raw.json | readback --db FILE";

fn main() -> ExitCode {
    match run() {
        Ok(value) => {
            let output = serde_json::to_vec_pretty(&value).expect("JSON value");
            let mut stdout = io::stdout().lock();
            if stdout
                .write_all(&output)
                .and_then(|()| writeln!(stdout))
                .is_err()
            {
                return fail(4, "無法寫出觀測素材");
            }
            ExitCode::SUCCESS
        }
        Err((code, message)) => fail(code, &message),
    }
}

fn run() -> Result<Value, (u8, String)> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err((2, USAGE.into()));
    }
    let path = PathBuf::from(&args[2]);
    match (args[0].to_str(), args[1].to_str()) {
        (Some("material"), Some("--config")) => {
            let path = check_existing_io_path(&path).map_err(|error| (3, error))?;
            let bytes = std::fs::read(path).map_err(|_| (4, "無法讀取測試設定".into()))?;
            let config =
                serde_json::from_slice(&bytes).map_err(|_| (3, "測試設定格式錯誤".into()))?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| (4, "無法取得時間".into()))?
                .as_millis();
            let now = u64::try_from(now).map_err(|_| (4, "觀測時間溢位".into()))?;
            material(&config, now).map_err(|error| (3, error))
        }
        (Some(command @ ("seed-readiness" | "readback")), Some("--db")) => {
            let path = check_disposable_db(&path).map_err(|error| (3, error))?;
            if command == "readback" {
                return readback(&path).map_err(|error| (4, error));
            }
            let mut bytes = Vec::new();
            io::stdin()
                .take(4 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| (4, "無法讀取原始觀測 stdin".into()))?;
            if bytes.len() > 4 * 1024 * 1024 {
                return Err((3, "原始觀測過大".into()));
            }
            let input =
                serde_json::from_slice(&bytes).map_err(|_| (3, "原始觀測格式錯誤".into()))?;
            seed(&path, &input).map_err(|error| (3, error))
        }
        _ => Err((2, USAGE.into())),
    }
}

fn check_disposable_db(path: &Path) -> Result<PathBuf, String> {
    let canonical = check_existing_io_path(path)?;
    // Host tests use run-scoped temporary roots; container callers use T0-01's inspected /state.
    let scoped = canonical.ancestors().any(|ancestor| {
        ancestor
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("thala-m5-t0-"))
    });
    let container = canonical == Path::new("/state/state.db")
        && std::env::var("THALA_CONTAINER")
            .ok()
            .and_then(|name| expected_state_volume(&name))
            .is_some_and(|volume| {
                std::fs::read_to_string("/proc/self/mountinfo")
                    .ok()
                    .is_some_and(|mountinfo| has_state_mount(&mountinfo, &volume))
            });
    if !scoped && !container {
        return Err("DB 不在本次 T0 暫存目錄或經隔離檢查的 T0 runtime /state mount".into());
    }
    Ok(canonical)
}

/// Resolve an existing input before any fixture read or store operation, and reject both the
/// requested path and its symlink target when either touches a protected host root.
fn check_existing_io_path(path: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|_| "須提供存在且可解析的 T0 輸入路徑")?;
    let requested = lexical_absolute(path)?;
    let mut protected = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let logical_home = lexical_absolute(&home)?;
        let canonical_home = home.canonicalize().unwrap_or(logical_home.clone());
        for root in [
            logical_home.join("thala-host"),
            logical_home.join(".thala-cred-src"),
            canonical_home.join("thala-host"),
            canonical_home.join(".thala-cred-src"),
        ] {
            protected.push(root.clone());
            if let Ok(canonical_root) = root.canonicalize() {
                protected.push(canonical_root);
            }
        }
    }
    if protected.iter().any(|root| {
        requested == *root
            || requested.starts_with(root)
            || canonical == *root
            || canonical.starts_with(root)
    }) {
        return Err("正式 host root 不允許 fixture 讀寫".into());
    }
    Ok(canonical)
}

fn lexical_absolute(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| "無法解析 T0 輸入路徑")?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn expected_state_volume(container: &str) -> Option<String> {
    let run_id = container
        .strip_prefix("thala-m5-t0-")?
        .strip_suffix("-runtime")?;
    if run_id.is_empty()
        || !run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return None;
    }
    Some(format!("thala-m5-t0-{run_id}-state"))
}

fn has_state_mount(mountinfo: &str, expected_volume: &str) -> bool {
    mountinfo.lines().any(|line| {
        let Some((mount, filesystem)) = line.split_once(" - ") else {
            return false;
        };
        let mount_fields: Vec<_> = mount.split_whitespace().collect();
        let filesystem_fields: Vec<_> = filesystem.split_whitespace().collect();
        if mount_fields.get(4) != Some(&"/state") || filesystem_fields.len() < 2 {
            return false;
        }
        // Docker named-volume mountinfo exposes its host volume directory in either the mount
        // root or filesystem source, depending on the storage driver. Require the exact run-owned
        // name; a /state mount alone, including a formal or another run's volume, is insufficient.
        [
            mount_fields.get(3).copied(),
            filesystem_fields.get(1).copied(),
        ]
        .into_iter()
        .flatten()
        .any(|path| named_volume_path(path, expected_volume))
    })
}

fn named_volume_path(path: &str, expected_volume: &str) -> bool {
    let components: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    components.windows(3).any(|window| {
        window[0] == "volumes" && window[1] == expected_volume && window[2] == "_data"
    })
}

fn fail(code: u8, message: &str) -> ExitCode {
    eprintln!("thala-m5-t0-fixture: {message}");
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::{expected_state_volume, has_state_mount};

    #[test]
    fn t0_state_mapping_requires_the_exact_run_owned_volume_source() {
        let expected = "thala-m5-t0-run-01-state";
        assert!(has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 / /state rw - ext4 /var/lib/docker/volumes/thala-state/_data rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 / /state rw - ext4 /var/lib/docker/volumes/thala-m5-t0-other-state/_data rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 / / rw - ext4 /dev/mock rw",
            expected,
        ));
        assert_eq!(
            expected_state_volume("thala-m5-t0-run-01-runtime").as_deref(),
            Some(expected)
        );
        assert_eq!(expected_state_volume("thala-m5-t0--runtime"), None);
    }
}
