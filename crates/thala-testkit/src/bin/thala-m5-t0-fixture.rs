//! ci-test only: T0 fake raw observation material, store seeding and readback.
//! No default DB/config path. All state must be explicitly provided by the disposable run.

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use thala_testkit::m5_t0_evidence;
use thala_testkit::m5_t0_readiness::{material, readback, seed};

const USAGE: &str = "usage: thala-m5-t0-fixture material --run-root DIR --config FILE | {seed-readiness|readback|evidence-material|seed-evidence} --db FILE --run-root DIR | {seed-readiness|readback|evidence-material|seed-evidence} --db /state/state.db --state-mountpoint PATH (seed commands read source-marked JSON from stdin)";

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
    match args.first().and_then(|value| value.to_str()) {
        Some("material") if args.len() == 5 && args[1] == "--run-root" && args[3] == "--config" => {
            let root = check_run_root(Path::new(&args[2])).map_err(|error| (3, error))?;
            let path =
                check_host_io_path(Path::new(&args[4]), &root).map_err(|error| (3, error))?;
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
        Some(command @ ("seed-readiness" | "readback" | "evidence-material" | "seed-evidence")) => {
            let (path, run_root, state_mountpoint) =
                parse_db_args(&args[1..]).map_err(|error| (2, error))?;
            let path = check_disposable_db(&path, run_root.as_deref(), state_mountpoint.as_deref())
                .map_err(|error| (3, error))?;
            if command == "readback" {
                return readback(&path).map_err(|error| (4, error));
            }
            if command == "evidence-material" {
                return m5_t0_evidence::material(&path).map_err(|error| (3, error));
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
            if command == "seed-evidence" {
                m5_t0_evidence::seed(&path, &input).map_err(|error| (3, error))
            } else {
                seed(&path, &input).map_err(|error| (3, error))
            }
        }
        _ => Err((2, USAGE.into())),
    }
}

fn parse_db_args(
    args: &[std::ffi::OsString],
) -> Result<(PathBuf, Option<PathBuf>, Option<String>), String> {
    if args.len() != 4 || args[0] != "--db" {
        return Err(USAGE.into());
    }
    let path = PathBuf::from(&args[1]);
    let (run_root, state_mountpoint) = if args[2] == "--run-root" {
        (Some(PathBuf::from(&args[3])), None)
    } else if args[2] == "--state-mountpoint" {
        (None, Some(args[3].to_string_lossy().into_owned()))
    } else {
        return Err(USAGE.into());
    };
    Ok((path, run_root, state_mountpoint))
}

fn check_disposable_db(
    path: &Path,
    run_root: Option<&Path>,
    state_mountpoint: Option<&str>,
) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|_| "須提供存在且可解析的 T0 DB 路徑")?;
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")
        .map_err(|_| "無法讀取容器 mountinfo，拒絕 DB 存取")?;
    check_disposable_db_with_mountinfo(path, &canonical, run_root, state_mountpoint, &mountinfo)
}

fn check_disposable_db_with_mountinfo(
    requested_path: &Path,
    canonical_path: &Path,
    run_root: Option<&Path>,
    state_mountpoint: Option<&str>,
    mountinfo: &str,
) -> Result<PathBuf, String> {
    let data_mounts = container_data_mounts(mountinfo)?;
    let in_container_mount = data_mounts
        .iter()
        .any(|mount| canonical_path == mount || canonical_path.starts_with(mount));
    if in_container_mount {
        if canonical_path != Path::new("/state/state.db") {
            return Err("容器資料 mount 內只允許 /state/state.db".into());
        }
        let mountpoint =
            state_mountpoint.ok_or("容器 DB 必須提供 inspect 驗證的 state Mountpoint")?;
        if !has_state_mount(mountinfo, mountpoint) {
            return Err("容器 /state mount 與 inspect 的 Mountpoint 不一致".into());
        }
        return Ok(canonical_path.to_path_buf());
    }
    if state_mountpoint.is_some() {
        return Err("--state-mountpoint 僅適用於 /state/state.db".into());
    }
    let run_root = check_run_root(run_root.ok_or("host fixture 必須明確提供 --run-root")?)?;
    if data_mounts.iter().any(|mount| {
        mount == &run_root || mount.starts_with(&run_root) || run_root.starts_with(mount)
    }) {
        return Err("host run root 不得等於、涵蓋或位於容器資料 mount".into());
    }
    check_host_io_path(requested_path, &run_root)
}

fn container_data_mounts(mountinfo: &str) -> Result<Vec<PathBuf>, String> {
    let mut mounts = Vec::new();
    for line in mountinfo.lines() {
        let Some((mount, filesystem)) = line.split_once(" - ") else {
            return Err("容器 mountinfo 格式錯誤".into());
        };
        let mount_fields: Vec<_> = mount.split_whitespace().collect();
        let filesystem_fields: Vec<_> = filesystem.split_whitespace().collect();
        if mount_fields.len() < 6 || filesystem_fields.len() < 2 {
            return Err("容器 mountinfo 格式錯誤".into());
        }
        let Some(mountpoint) = decode_mountinfo_path(mount_fields[4]) else {
            return Err("容器 mountinfo 路徑格式錯誤".into());
        };
        if ["/state", "/git", "/claim", "/releases"].contains(&mountpoint.as_str()) {
            mounts.push(PathBuf::from(mountpoint));
        }
    }
    Ok(mounts)
}

fn check_run_root(path: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|_| "須提供存在且可解析的 T0 run root")?;
    let requested = lexical_absolute(path)?;
    if is_protected_path(&requested) || is_protected_path(&canonical) {
        return Err("T0 run root 不得位於正式 host root".into());
    }
    Ok(canonical)
}

fn check_host_io_path(path: &Path, run_root: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|_| "須提供存在且可解析的 T0 輸入路徑")?;
    let requested = lexical_absolute(path)?;
    let requested_root = lexical_absolute(run_root)?;
    if !requested.starts_with(&requested_root) || !canonical.starts_with(run_root) {
        return Err("host fixture I/O 必須位於明確指定的 T0 run root".into());
    }
    if is_protected_path(&requested) || is_protected_path(&canonical) {
        return Err("正式 host root 不允許 fixture 讀寫".into());
    }
    Ok(canonical)
}

fn is_protected_path(path: &Path) -> bool {
    protected_roots()
        .iter()
        .any(|root| path == root || path.starts_with(root))
}

fn protected_roots() -> Vec<PathBuf> {
    let mut protected = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let logical_home = lexical_absolute(&home).ok();
        let canonical_home = home.canonicalize().ok();
        for base in [logical_home, canonical_home].into_iter().flatten() {
            for root in [base.join("thala-host"), base.join(".thala-cred-src")] {
                protected.push(root.clone());
                if let Ok(canonical_root) = root.canonicalize() {
                    protected.push(canonical_root);
                }
            }
        }
    }
    protected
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

fn has_state_mount(mountinfo: &str, expected_mountpoint: &str) -> bool {
    if !Path::new(expected_mountpoint).is_absolute()
        || expected_mountpoint.ends_with('/')
        || expected_mountpoint.contains('\0')
    {
        return false;
    }
    let mut state_rows = Vec::new();
    for line in mountinfo.lines() {
        let Some((mount, filesystem)) = line.split_once(" - ") else {
            return false;
        };
        let mount_fields: Vec<_> = mount.split_whitespace().collect();
        let filesystem_fields: Vec<_> = filesystem.split_whitespace().collect();
        if mount_fields.len() < 6 || filesystem_fields.len() < 2 {
            return false;
        }
        let Some(root) = decode_mountinfo_path(mount_fields[3]) else {
            return false;
        };
        if mount_fields[4] == "/state" {
            state_rows.push(root == expected_mountpoint);
        }
    }
    state_rows.len() == 1 && state_rows.pop() == Some(true)
}

fn decode_mountinfo_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            let escape = bytes.get(index + 1..index + 4)?;
            let digit = |byte: u8| (b'0'..=b'7').contains(&byte).then_some(byte - b'0');
            let value = digit(escape[0])? * 64 + digit(escape[1])? * 8 + digit(escape[2])?;
            if !matches!(value, 0x20 | 0x09 | 0x0a | 0x5c) {
                return None;
            }
            decoded.push(value);
            index += 4;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn fail(code: u8, message: &str) -> ExitCode {
    eprintln!("thala-m5-t0-fixture: {message}");
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::{check_disposable_db_with_mountinfo, decode_mountinfo_path, has_state_mount};
    use std::path::Path;

    const T0_MOUNTS: &str = "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data /state rw - ext4 /dev/mock rw\n32 20 0:29 /var/lib/docker/volumes/thala-m5-t0-run-01-git/_data /git rw - ext4 /dev/mock rw\n33 20 0:30 /var/lib/docker/volumes/thala-m5-t0-run-01-claim/_data /claim rw - ext4 /dev/mock rw\n34 20 0:31 /var/lib/docker/volumes/thala-m5-t0-run-01-releases/_data /releases rw - ext4 /dev/mock rw";

    // These paths describe Linux Docker mountinfo, not native host paths.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires Linux Docker mount paths")]
    #[test]
    fn t0_state_mapping_requires_the_exact_inspected_mountpoint() {
        let expected = "/var/lib/docker/volumes/thala-m5-t0-run-01-state/_data";
        assert!(has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-state/_data /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-other-state/_data /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data / rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-state/_data/volumes/thala-m5-t0-run-01-state/_data /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data/extra /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 / /state rw - ext4 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data rw",
            expected,
        ));
        assert!(!has_state_mount(
            "31 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data /state rw - ext4 /dev/mock rw\n32 20 0:28 /var/lib/docker/volumes/thala-m5-t0-run-01-state/_data /state rw - ext4 /dev/mock rw",
            expected,
        ));
        assert!(
            decode_mountinfo_path("/mnt/escaped\\040path").as_deref() == Some("/mnt/escaped path")
        );
        assert_eq!(decode_mountinfo_path("/mnt/bad\\999path"), None);
    }

    #[test]
    fn t0_mountpoint_argument_requires_an_absolute_unambiguous_path() {
        for invalid in [
            "",
            "relative/path",
            "/var/lib/volume/",
            "/var/lib/volume\0x",
        ] {
            assert!(!has_state_mount(
                "31 20 0:28 /var/lib/volume /state rw - ext4 /dev/mock rw",
                invalid,
            ));
        }
        assert!(!has_state_mount("malformed row /state", "/var/lib/volume",));
        assert!(!has_state_mount(
            "malformed row\n31 20 0:28 /var/lib/volume /state rw - ext4 /dev/mock rw",
            "/var/lib/volume",
        ));
    }

    // These paths describe Linux Docker mountinfo, not native host paths.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires Linux Docker mount paths")]
    #[test]
    fn t0_container_path_aliases_and_mount_roots_cannot_take_host_io_branch() {
        let inspected = "/var/lib/docker/volumes/thala-m5-t0-run-01-state/_data";
        for (raw_path, canonical_path, run_root) in [
            ("/state/../state/state.db", "/state/state.db", "/state"),
            ("/tmp/state-link.db", "/state/state.db", "/tmp"),
            ("/git/nested/state.db", "/git/nested/state.db", "/tmp"),
            ("/claim/db", "/claim/db", "/tmp"),
            ("/releases/db", "/releases/db", "/tmp"),
        ] {
            let argv = ["seed-readiness", "--db", raw_path, "--run-root", run_root];
            let parsed = super::parse_db_args(
                &argv[1..]
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let error = check_disposable_db_with_mountinfo(
                &parsed.0,
                Path::new(canonical_path),
                parsed.1.as_deref(),
                parsed.2.as_deref(),
                T0_MOUNTS,
            )
            .unwrap_err();
            assert!(
                error.contains("容器") || error.contains("mount"),
                "argv={argv:?}, error={error}"
            );
        }

        let argv = [
            "seed-readiness",
            "--db",
            "/state/state.db",
            "--state-mountpoint",
            inspected,
        ];
        let parsed = super::parse_db_args(
            &argv[1..]
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            check_disposable_db_with_mountinfo(
                &parsed.0,
                Path::new("/state/state.db"),
                parsed.1.as_deref(),
                parsed.2.as_deref(),
                T0_MOUNTS,
            )
            .unwrap(),
            Path::new("/state/state.db")
        );
    }
}
