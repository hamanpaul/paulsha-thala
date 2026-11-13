//! ci-test only: T0 fake raw observation material, store seeding and readback.
//! No default DB/config path. All state must be explicitly provided by the disposable run.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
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
            check_disposable_db(&path).map_err(|error| (3, error))?;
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

fn check_disposable_db(path: &Path) -> Result<(), String> {
    let canonical = path.canonicalize().map_err(|_| "須提供已初始化的 T0 DB")?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|path| path.canonicalize().ok());
    if home.as_ref().is_some_and(|home| {
        [home.join("thala-host"), home.join(".thala-cred-src")]
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .any(|root| canonical == root || canonical.starts_with(root))
    }) {
        return Err("正式 host root 不允許用於 T0 DB".into());
    }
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
            .is_some_and(|name| name.starts_with("thala-m5-t0-") && name.ends_with("-runtime"))
        && std::fs::read_to_string("/proc/self/mountinfo")
            .ok()
            .is_some_and(|mountinfo| has_state_mount(&mountinfo));
    if !scoped && !container {
        return Err("DB 不在本次 T0 暫存目錄或經隔離檢查的 T0 runtime /state mount".into());
    }
    Ok(())
}

fn has_state_mount(mountinfo: &str) -> bool {
    mountinfo
        .lines()
        .any(|line| line.split_whitespace().nth(4) == Some("/state"))
}

fn fail(code: u8, message: &str) -> ExitCode {
    eprintln!("thala-m5-t0-fixture: {message}");
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::has_state_mount;

    #[test]
    fn t0_state_mapping_requires_a_real_state_mount_entry() {
        assert!(has_state_mount(
            "31 20 0:28 / /state rw,nosuid - ext4 /dev/mock rw"
        ));
        assert!(!has_state_mount(
            "31 20 0:28 / / rw,nosuid - ext4 /dev/mock rw"
        ));
    }
}
