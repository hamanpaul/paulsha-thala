//! M5 WP10-3：容器 job 的 harness 設定檔寫入（規格 §9.2 第 3 點、I-CX1）。
//!
//! 版面 L（WP10-0）：父目錄 `<runtime_root>/harness-config`，每 job 根目錄
//! `<job>@<attempt>`。`HarnessConfigFileRecord` 表達不了 symlink 與可寫子目錄，
//! Codex 專用的 `auth.json` symlink 寫死在本模組。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use thala_domain::job::JobRef;
use thala_domain::{agent::HarnessKind, trial::ReadinessOutcomeKind};

use crate::agents::{HarnessCommandTable, HarnessConfigFileRecord};
use crate::config::{DaemonConfig, DeploymentKind};

const HARNESS_CONFIG_PARENT: &str = "harness-config";
const FILE_MODE: u32 = 0o444;
#[cfg(unix)]
const AUTH_LINK_NAME: &str = "auth.json";
#[cfg(unix)]
const PARENT_MODE: u32 = 0o711;
#[cfg(unix)]
const ROOT_MODE: u32 = 0o1770;

/// host 登記的形狀與 RC build 綁定；不讀容器檔案、不信任單一「已登記」布林。
/// 回傳前不回顯任何 host 檔案內容。
fn codex_acceptance_matches(
    acceptance: Option<&serde_json::Value>,
    build: thala_domain::ids::BuildId,
) -> bool {
    let Some(record) = acceptance.and_then(serde_json::Value::as_object) else {
        return false;
    };
    let text = |key| record.get(key).and_then(serde_json::Value::as_str);
    let digest = |value: Option<&str>| {
        value.is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    };
    text("rc_build_id") == Some(build.0.to_string().as_str())
        && ["f_cdx4", "uid_recheck", "f_egr9"]
            .iter()
            .all(|key| text(key) == Some("Pass"))
        && digest(text("evidence_digest"))
        && ["registered_by", "registered_at"]
            .iter()
            .all(|key| text(key).is_some_and(|s| !s.trim().is_empty()))
}

/// 判定容器 codex 的 M5 派工閘；local 部署不受此閘約束。
/// FullWithCodex 只由 T1 凍結選定；驗收登記不能動態更改 roster。
pub fn codex_container_dispatch_readiness(
    config: &DaemonConfig,
    freeze: Option<&thala_domain::measurement::MeasurementFreezeRecord>,
    acceptance: Option<&serde_json::Value>,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Note, Pass};

    if config.deployment != DeploymentKind::Container {
        return (Note, "Local 部署不適用".to_owned());
    }
    let codex_enabled = config
        .harness_tables
        .iter()
        .any(|table| table.harness == HarnessKind::Codex && table.dispatch_enabled);
    if let Some(freeze) = freeze.filter(|f| {
        f.measurement_input
            .as_ref()
            .is_some_and(|i| i.required_routes.iter().any(|m| m.harness == "codex"))
    }) {
        if !codex_acceptance_matches(acceptance, freeze.rc_build_id) {
            return (
                Fail,
                "容器 codex 驗收登記缺失、不合格或 rc_build_id 與凍結不符（I-CX2、m5-owner-69）"
                    .into(),
            );
        }
        return if codex_enabled {
            (
                Pass,
                "容器 codex RC 驗收已登記，FullWithCodex 派工已啟用（m5-owner-69）".into(),
            )
        } else {
            (
                Fail,
                "FullWithCodex 已凍結但容器 codex 尚未啟用派工（I-CX2）".into(),
            )
        };
    }
    if codex_enabled {
        (
            Fail,
            "容器 codex 驗收登記並凍結 FullWithCodex 前不得派工（I-CX2、m5-owner-69）".into(),
        )
    } else {
        (
            Note,
            "容器 codex 停派至 RC 驗收登記並凍結 FullWithCodex（m5-owner-69）".into(),
        )
    }
}

/// 版面 L 的每 job 根目錄。只計算路徑，不碰檔案系統。
pub fn config_root_for(config: &DaemonConfig, job: &JobRef) -> PathBuf {
    config_parent(config).join(format!("{}@{}", job.job, job.attempt))
}

/// 依出貨表寫入本 job 的設定檔。
///
/// 過濾後沒有適用列時回 `Ok(None)` 且不建立目錄。成功且有 `env_pointer` 時回
/// `(變數名, 根目錄絕對路徑)`；檔已寫但每個 `env_pointer` 都是 `None` 時回 `Ok(None)`。
/// 任一步失敗會盡力刪除這次建立的 job 根目錄，再把原錯誤回傳。
pub fn write_job_config_files(
    config: &DaemonConfig,
    table: &HarnessCommandTable,
    job: &JobRef,
    job_home: &Path,
    lease: Option<(u32, u32)>,
) -> io::Result<Option<(String, String)>> {
    let applicable = applicable_files(&table.config_files, config.deployment);
    if applicable.is_empty() {
        return Ok(None);
    }
    let root = config_root_for(config, job);
    let parent = config_parent(config);
    // 出貨表檢查被繞過時仍拒絕跳出根目錄的路徑，且在建目錄前就拒絕。
    for file in &applicable {
        contained_config_path(&root, &file.path)?;
    }
    let pointer = shared_env_pointer(&applicable)?;
    ensure_real_directory(&parent)?;
    fs::create_dir(&root)?;
    let written = populate_root(&parent, &root, job_home, &applicable, pointer, lease);
    if written.is_err() {
        let _ = fs::remove_dir_all(&root);
    }
    written
}

fn config_parent(config: &DaemonConfig) -> PathBuf {
    Path::new(&config.paths.runtime_root).join(HARNESS_CONFIG_PARENT)
}

fn applicable_files(
    files: &[HarnessConfigFileRecord],
    deployment: DeploymentKind,
) -> Vec<&HarnessConfigFileRecord> {
    files
        .iter()
        .filter(|file| file.deployments.is_empty() || file.deployments.contains(&deployment))
        .collect()
}

fn shared_env_pointer(files: &[&HarnessConfigFileRecord]) -> io::Result<Option<String>> {
    let mut seen: Option<&str> = None;
    for file in files {
        let Some(name) = file.env_pointer.as_deref() else {
            continue;
        };
        if let Some(previous) = seen {
            if previous != name {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "config env_pointer values disagree",
                ));
            }
        } else {
            seen = Some(name);
        }
    }
    Ok(seen.map(str::to_owned))
}

fn populate_root(
    parent: &Path,
    root: &Path,
    job_home: &Path,
    files: &[&HarnessConfigFileRecord],
    pointer: Option<String>,
    lease: Option<(u32, u32)>,
) -> io::Result<Option<(String, String)>> {
    let mut written = Vec::with_capacity(files.len());
    for file in files {
        written.push(write_config_file(root, file)?);
    }
    link_codex_auth(root, job_home)?;
    apply_lease_ownership(parent, root, &written, lease)?;
    let absolute = std::path::absolute(root)?;
    let text = path_to_string(&absolute)?;
    Ok(pointer.map(|name| (name, text)))
}

fn write_config_file(root: &Path, file: &HarnessConfigFileRecord) -> io::Result<PathBuf> {
    let path = contained_config_path(root, &file.path)?;
    {
        let mut handle = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        handle.write_all(file.contents.as_bytes())?;
        handle.sync_all()?;
    }
    set_mode(&path, FILE_MODE)?;
    Ok(path)
}

/// Codex 讀 `$CODEX_HOME/auth.json`，cred_grant 把憑證寫在 job HOME 的 `.codex/auth.json`。
/// symlink 目標可以尚不存在；寫入會穿過連結，連結本身留在根目錄。
fn link_codex_auth(root: &Path, job_home: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let target = std::path::absolute(job_home)?
            .join(".codex")
            .join(AUTH_LINK_NAME);
        std::os::unix::fs::symlink(target, root.join(AUTH_LINK_NAME))?;
    }
    #[cfg(not(unix))]
    let _ = (root, job_home);
    Ok(())
}

/// 租約 UID 不擁有設定檔。檔是 root:root 0444；根目錄群組是租約 GID、模式 1770
/// （群組可建 `tmp/`、`log/`，sticky 使租約 UID 不能刪除 root 的檔）；父目錄 0711。
/// `lease` 的 UID 不拿來 chown：設定檔必須維持 root 擁有。
fn apply_lease_ownership(
    parent: &Path,
    root: &Path,
    files: &[PathBuf],
    lease: Option<(u32, u32)>,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        let Some((_lease_uid, lease_gid)) = lease else {
            return Ok(());
        };
        for path in files {
            // chown(2) 會跟隨 symlink。這裡只含 create_new 的一般檔，不含 auth.json。
            crate::platform::unix::set_owner(path, 0, 0)?;
        }
        crate::platform::unix::set_owner(root, 0, lease_gid)?;
        set_mode(root, ROOT_MODE)?;
        crate::platform::unix::set_owner(parent, 0, 0)?;
        set_mode(parent, PARENT_MODE)?;
    }
    #[cfg(not(unix))]
    let _ = (parent, root, files, lease);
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

fn ensure_real_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => require_real_directory(&metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                require_real_directory(&fs::symlink_metadata(path)?)
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    }
}

fn require_real_directory(metadata: &fs::Metadata) -> io::Result<()> {
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "harness-config parent must be a real directory",
        ));
    }
    Ok(())
}

fn contained_config_path(root: &Path, relative: &str) -> io::Result<PathBuf> {
    if !relative_config_path_allowed(relative) {
        return Err(escaped_path());
    }
    let candidate = root.join(relative);
    if !stays_within(root, &candidate) {
        return Err(escaped_path());
    }
    Ok(candidate)
}

fn escaped_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "config path escapes the job root",
    )
}

/// 與出貨表的路徑檢查同形：相對路徑、拒絕 `..`、絕對路徑與磁碟機代號。
fn relative_config_path_allowed(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\0')
        || path.contains('\n')
        || path.contains('\r')
        || path_contains_drive_designator(path)
    {
        return false;
    }
    let mut saw_file = false;
    for component in path.split(['/', '\\']) {
        if component.is_empty() || component == "." || component == ".." {
            return false;
        }
        saw_file = true;
    }
    saw_file
}

fn path_contains_drive_designator(path: &str) -> bool {
    path.as_bytes()
        .windows(2)
        .any(|pair| pair[0].is_ascii_alphabetic() && pair[1] == b':')
}

fn stays_within(root: &Path, candidate: &Path) -> bool {
    let root_parts = lexical_components(root);
    let candidate_parts = lexical_components(candidate);
    candidate_parts.len() > root_parts.len() && candidate_parts.starts_with(&root_parts)
}

fn lexical_components(path: &Path) -> Vec<Component<'_>> {
    let mut kept = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(kept.last(), Some(Component::Normal(_))) {
                    kept.pop();
                } else {
                    kept.push(component);
                }
            }
            other => kept.push(other),
        }
    }
    kept
}

fn path_to_string(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "config root path is not utf-8"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;

    use super::{codex_container_dispatch_readiness, config_root_for, write_job_config_files};
    use crate::agents::{load_harness_command_table, HarnessCommandTable};
    use crate::config::{DaemonConfig, DeploymentKind};

    fn test_config(root: &Path, deployment: DeploymentKind) -> DaemonConfig {
        let path = |name: &str| root.join(name).to_string_lossy().into_owned();
        let mut config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": path("state"),
                "state_db": path("state/state.db"),
                "runtime_root": path("runtime"),
                "worktree_root": path("worktrees"),
                "isolation_root": path("isolation"),
                "job_home_root": path("homes"),
                "skill_mount_root": path("mounts"),
                "skills_root": path("skills"),
                "skill_cache_root": path("cache"),
                "credential_source_home": path("credentials"),
                "monitor_endpoint": path("state/monitor.sock")
            },
            "repo_dir": path("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .expect("deserialize minimal daemon config");
        config.deployment = deployment;
        config
    }

    fn sample_job() -> JobRef {
        JobRef {
            job: JobId::from("codex-job"),
            attempt: 3,
        }
    }

    fn codex_table() -> HarnessCommandTable {
        load_harness_command_table(format!("{}/harness/codex.json", env!("CARGO_MANIFEST_DIR")))
            .expect("shipped codex table")
    }

    #[test]
    fn m5_codex_dispatch_readiness_local_is_note() {
        let temp = tempfile::tempdir().unwrap();
        let config = test_config(temp.path(), DeploymentKind::Local);

        assert_eq!(
            codex_container_dispatch_readiness(&config, None, None),
            (
                thala_domain::trial::ReadinessOutcomeKind::Note,
                "Local 部署不適用".to_owned()
            )
        );
    }

    fn prepare_runtime(config: &DaemonConfig) -> PathBuf {
        let runtime = PathBuf::from(&config.paths.runtime_root);
        fs::create_dir_all(&runtime).unwrap();
        runtime
    }

    #[test]
    fn m5_harness_config_container_writes_readonly_file_and_returns_env_pointer() {
        let temp = tempfile::tempdir().unwrap();
        let config = test_config(temp.path(), DeploymentKind::Container);
        prepare_runtime(&config);
        let table = codex_table();
        let job = sample_job();
        let job_home = temp.path().join("home");
        fs::create_dir_all(&job_home).unwrap();

        let result = write_job_config_files(&config, &table, &job, &job_home, None)
            .unwrap()
            .expect("container deployment returns the env pointer");
        let root = std::path::absolute(config_root_for(&config, &job)).unwrap();
        assert_eq!(result.0, "CODEX_HOME");
        assert_eq!(Path::new(&result.1), root);

        let config_path = root.join("config.toml");
        assert_eq!(
            fs::read_to_string(&config_path).unwrap(),
            table.config_files[0].contents
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&config_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode, 0o444,
                "config file must be 0444, not the umask default"
            );
            let link = root.join("auth.json");
            assert!(
                link.symlink_metadata().unwrap().file_type().is_symlink(),
                "auth.json must be a symlink"
            );
            let expected_target = std::path::absolute(&job_home)
                .unwrap()
                .join(".codex")
                .join("auth.json");
            assert_eq!(fs::read_link(&link).unwrap(), expected_target);
        }
    }

    #[test]
    fn m5_harness_config_local_deployment_writes_config() {
        let temp = tempfile::tempdir().unwrap();
        let config = test_config(temp.path(), DeploymentKind::Local);
        fs::create_dir_all(&config.paths.runtime_root).unwrap();
        let table = codex_table();
        let job = sample_job();
        let job_home = temp.path().join("home");

        let result = write_job_config_files(&config, &table, &job, &job_home, None).unwrap();
        let root = std::path::absolute(config_root_for(&config, &job)).unwrap();
        assert_eq!(
            result,
            Some(("CODEX_HOME".into(), root.display().to_string()))
        );
        assert_eq!(
            fs::read_to_string(root.join("config.toml")).unwrap(),
            table.config_files[0].contents
        );
    }

    #[test]
    fn m5_harness_config_existing_target_refuses_without_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let config = test_config(temp.path(), DeploymentKind::Container);
        let table = codex_table();
        let job = sample_job();
        let job_home = temp.path().join("home");
        fs::create_dir_all(&job_home).unwrap();
        let root = config_root_for(&config, &job);
        fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.toml");
        let original = "kept-by-test\n";
        fs::write(&config_path, original).unwrap();
        let names_before = entry_names(&root);

        let error = write_job_config_files(&config, &table, &job, &job_home, None).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        assert_eq!(entry_names(&root), names_before);
    }

    #[test]
    fn m5_harness_config_rejects_path_escape() {
        let temp = tempfile::tempdir().unwrap();
        let config = test_config(temp.path(), DeploymentKind::Container);
        prepare_runtime(&config);
        let mut table = codex_table();
        assert!(!table.config_files.is_empty());
        table.config_files[0].path = "../x".to_owned();
        let job = sample_job();
        let job_home = temp.path().join("home");
        fs::create_dir_all(&job_home).unwrap();
        let outside = temp.path().parent().unwrap().join("x");
        let outside_before = outside.exists();

        write_job_config_files(&config, &table, &job, &job_home, None).unwrap_err();
        let root = config_root_for(&config, &job);
        assert!(
            !root.join("../x").exists(),
            "escaped config path must not be written"
        );
        assert!(!Path::new(&config.paths.runtime_root).join("x").exists());
        assert!(!Path::new(&config.paths.runtime_root)
            .join("harness-config")
            .join("x")
            .exists());
        assert_eq!(
            outside.exists(),
            outside_before,
            "path escape must not create a file outside the tempdir"
        );
    }

    fn entry_names(directory: &Path) -> Vec<String> {
        let mut names = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }
}
