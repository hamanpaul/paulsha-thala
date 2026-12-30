//! `thala admin`：check-config、init-layout --repair、claims 列舉。

use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs;
#[cfg(any(unix, test))]
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use crate::cli::CliError;
use crate::config::{DaemonConfig, DeploymentKind};
use clap::Subcommand;

/// `thala admin` 子命令。
#[derive(Debug, clap::Args)]
pub(crate) struct AdminArgs {
    #[command(subcommand)]
    command: AdminCommand,
}

#[derive(Debug, Subcommand)]
enum AdminCommand {
    /// 檢查設定可載入，並驗證各 harness 的派工設定。
    CheckConfig,
    /// 修正容器布局的擁有者與權限。只接受 `--repair`。
    InitLayout {
        #[arg(long)]
        repair: bool,
    },
    /// 列舉 claims 的 id 與 closure（null、done、reject、other）。
    Claims,
    /// 唯讀退役盤點。
    RetireInventory,
    /// 回報安裝後的實際設定與物件權限。
    PostInstallFacts {
        #[arg(long)]
        target_branch: String,
    },
}

#[derive(Debug, serde::Serialize)]
struct ClaimClosure {
    id: String,
    closure: Option<&'static str>,
}

#[cfg(unix)]
struct RepairTarget {
    path: PathBuf,
    uid: u32,
    gid: u32,
    mode: u32,
    directory: bool,
}

/// 執行 `thala admin`。
pub(crate) fn run(
    args: &AdminArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        AdminCommand::CheckConfig => {
            let mut errors = Vec::new();
            let mut warnings = Vec::new();
            for repo in &config.repos {
                if let Err(error) = config.scoped_repo(repo, true) {
                    errors.push(format!("repo={}：{error}", repo.repo_id));
                }
            }
            for table in &config.harness_tables {
                if crate::agents::harness_table_free_commands_valid(table) {
                    continue;
                }
                let name = format!("{:?}", table.harness).to_ascii_lowercase();
                let reason = if table.harness == thala_domain::agent::HarnessKind::Copilot
                    && table.dispatch_enabled
                    && table.identity_pointer.is_none()
                {
                    "缺少 identity_pointer"
                } else {
                    "launch_argv／commands 靜態檢查未通過"
                };
                if table.dispatch_enabled {
                    errors.push(format!("{name}：{reason}"));
                } else {
                    warnings.push(format!("WARN {name}：{reason}"));
                }
            }
            if !errors.is_empty() {
                return Err(CliError::ConfigRejected(errors.join("\n")));
            }
            let mut output = "OK 設定可載入".to_owned();
            for repo in &config.repos {
                output.push_str(&format!("\nrepo={}", repo.repo_id));
            }
            for warning in warnings {
                output.push('\n');
                output.push_str(&warning);
            }
            Ok(output)
        }
        AdminCommand::Claims => claims(config),
        _ if !config.repos.is_empty() => Err(CliError::Rejected("這個管理命令需要指定單一 repo")),
        AdminCommand::InitLayout { repair } => init_layout(config, *repair),
        AdminCommand::RetireInventory => {
            let db = crate::cli::read_only_store(config)?;
            super::retire_inventory::run(config, &db)
        }
        AdminCommand::PostInstallFacts { target_branch } => {
            super::post_install_facts::run(config, target_branch)
        }
    }
}

fn init_layout(config: &DaemonConfig, repair: bool) -> Result<String, CliError> {
    if !repair {
        return Err(CliError::Rejected("修正只接受 --repair"));
    }
    if config.deployment != DeploymentKind::Container {
        return Err(CliError::Rejected("init-layout --repair 只適用容器部署"));
    }
    let core = config
        .core_uid
        .ok_or(CliError::Rejected("init-layout --repair 需要 core_uid"))?;
    #[cfg(not(unix))]
    {
        let _ = core;
        Err(CliError::Rejected("init-layout --repair 只支援 Linux"))
    }
    #[cfg(unix)]
    {
        if !crate::platform::unix::is_root() {
            return Err(CliError::Rejected("init-layout --repair 需要 root"));
        }
        apply_repair(config, core)?;
        Ok("OK init-layout --repair".to_owned())
    }
}

#[cfg(unix)]
fn apply_repair(config: &DaemonConfig, core: (u32, u32)) -> Result<(), CliError> {
    let repo = PathBuf::from(&config.repo_dir);
    let git = repo.join(".git");
    let skip_git = match fs::symlink_metadata(&git) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(CliError::Rejected("repo 的 .git 是 symlink"));
        }
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if repo_missing_or_empty(&repo)? {
                true
            } else {
                return Err(CliError::Rejected("repo 已有內容但缺少 .git"));
            }
        }
        Err(_) => return Err(CliError::Io),
    };
    for target in repair_targets(config, core) {
        if skip_git && target.path.starts_with(&git) {
            continue;
        }
        if let Some(parent) = target.path.parent() {
            fs::create_dir_all(parent).map_err(|_| CliError::Io)?;
        }
        let metadata = match fs::symlink_metadata(&target.path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(CliError::Rejected("布局路徑是 symlink"));
            }
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(CliError::Io),
        };
        match metadata {
            None if target.directory => {
                fs::create_dir(&target.path).map_err(|_| CliError::Io)?;
            }
            None => {
                fs::write(&target.path, b"").map_err(|_| CliError::Io)?;
            }
            Some(metadata) if target.directory && !metadata.is_dir() => {
                return Err(CliError::Rejected("布局路徑不是目錄"));
            }
            Some(metadata) if !target.directory && !metadata.is_file() => {
                return Err(CliError::Rejected("布局路徑不是一般檔"));
            }
            Some(_) => {}
        }
        std::os::unix::fs::chown(&target.path, Some(target.uid), Some(target.gid))
            .map_err(|_| CliError::Io)?;
        set_mode(&target.path, target.mode)?;
    }
    let objects = PathBuf::from(&config.repo_dir).join(".git").join("objects");
    if objects.is_dir() {
        repair_objects_tree(&objects, core)?;
    }
    Ok(())
}

#[cfg(unix)]
fn repair_objects_tree(objects: &Path, core: (u32, u32)) -> Result<(), CliError> {
    let mut pending = vec![objects.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = fs::symlink_metadata(&path).map_err(|_| CliError::Io)?;
        if metadata.file_type().is_symlink() {
            return Err(CliError::Rejected("objects 樹含有 symlink"));
        }
        std::os::unix::fs::chown(&path, Some(core.0), Some(core.1)).map_err(|_| CliError::Io)?;
        if metadata.is_dir() {
            set_mode(&path, 0o755)?;
            for entry in fs::read_dir(&path).map_err(|_| CliError::Io)? {
                pending.push(entry.map_err(|_| CliError::Io)?.path());
            }
        } else if metadata.is_file() {
            set_mode(&path, 0o444)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), CliError> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path).map_err(|_| CliError::Io)?.permissions();
    permissions.set_mode(mode);
    fs::set_permissions(path, permissions).map_err(|_| CliError::Io)
}

#[cfg(unix)]
fn repo_missing_or_empty(repo: &Path) -> Result<bool, CliError> {
    match fs::read_dir(repo) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(_) => Err(CliError::Io),
        Ok(mut entries) => entries
            .next()
            .transpose()
            .map(|entry| entry.is_none())
            .map_err(|_| CliError::Io),
    }
}

#[cfg(unix)]
fn repair_targets(config: &DaemonConfig, core: (u32, u32)) -> Vec<RepairTarget> {
    let mut targets = Vec::new();
    let state = PathBuf::from(&config.paths.state_dir);
    targets.push(RepairTarget {
        path: state.clone(),
        uid: core.0,
        gid: core.1,
        mode: 0o700,
        directory: true,
    });
    targets.push(RepairTarget {
        path: state.join("backups"),
        uid: core.0,
        gid: core.1,
        mode: 0o700,
        directory: true,
    });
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
        targets.push(RepairTarget {
            path: PathBuf::from(path),
            uid: 0,
            gid: 0,
            mode: 0o755,
            directory: true,
        });
    }
    let git = PathBuf::from(&config.repo_dir).join(".git");
    for name in [
        "",
        "config",
        "refs",
        "hooks",
        "info",
        "logs",
        "worktrees",
        "packed-refs",
    ] {
        let path = if name.is_empty() {
            git.clone()
        } else {
            git.join(name)
        };
        let file = name == "config" || name == "packed-refs";
        targets.push(RepairTarget {
            path,
            uid: core.0,
            gid: core.1,
            mode: if file { 0o644 } else { 0o755 },
            directory: !file,
        });
    }
    let objects = git.join("objects");
    for name in ["", "pack", "info"] {
        targets.push(RepairTarget {
            path: if name.is_empty() {
                objects.clone()
            } else {
                objects.join(name)
            },
            uid: core.0,
            gid: core.1,
            mode: 0o755,
            directory: true,
        });
    }
    targets.push(RepairTarget {
        path: PathBuf::from(&config.paths.import_quarantine_root),
        uid: core.0,
        gid: core.1,
        mode: 0o700,
        directory: true,
    });
    targets
}

fn claims(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = crate::cli::read_only_store(config)?;
    let mut statement = connection
        .prepare("SELECT claim_id, closure_kind FROM claims ORDER BY claim_id")
        .map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|_| CliError::Store)?;
    let mut listed = Vec::new();
    for row in rows {
        let (id, kind) = row.map_err(|_| CliError::Store)?;
        listed.push(ClaimClosure {
            id,
            closure: closure_label(kind.as_deref()),
        });
    }
    serde_json::to_string(&listed).map_err(|_| CliError::Store)
}

fn closure_label(kind: Option<&str>) -> Option<&'static str> {
    match kind {
        None => None,
        Some("done") => Some("done"),
        Some("reject") => Some("reject"),
        Some(_) => Some("other"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::fs;

    fn config(root: &Path) -> DaemonConfig {
        let root = root.to_string_lossy().into_owned();
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": format!("{root}/state"),
                "state_db": format!("{root}/state/state.db"),
                "runtime_root": format!("{root}/runtime"),
                "worktree_root": format!("{root}/work"),
                "isolation_root": format!("{root}/isolation"),
                "job_home_root": format!("{root}/home"),
                "skill_mount_root": format!("{root}/skill-mount"),
                "skills_root": format!("{root}/skills"),
                "skill_cache_root": format!("{root}/skill-cache"),
                "credential_source_home": root,
                "monitor_endpoint": format!("{root}/monitor.sock"),
                "import_quarantine_root": format!("{root}/git/.thala-import")
            },
            "repo_dir": format!("{root}/git/repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": [23000, 23000],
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
            "toolchain_executables": {},
            "deployment": "local"
        }))
        .unwrap()
    }

    #[test]
    fn check_config_validates_all_harness_tables() {
        use thala_domain::agent::HarnessKind;

        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.harness_tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        let check = |config: &DaemonConfig| {
            run(
                &AdminArgs {
                    command: AdminCommand::CheckConfig,
                },
                config,
                &BTreeMap::new(),
            )
        };
        assert_eq!(check(&config).unwrap(), "OK 設定可載入");

        let copilot = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Copilot)
            .unwrap();
        copilot.dispatch_enabled = true;
        copilot.identity_pointer = None;
        let error = format!("{:?}", check(&config).unwrap_err());
        assert!(
            error.contains("copilot") && error.contains("identity_pointer"),
            "{error}"
        );

        let codex = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Codex)
            .unwrap();
        codex.dispatch_enabled = true;
        codex.launch_argv = vec!["invalid".into()];
        let error = format!("{:?}", check(&config).unwrap_err());
        assert!(
            error.contains("codex") && error.contains("copilot"),
            "{error}"
        );
        assert_eq!(error.matches("靜態檢查").count(), 1);

        let copilot = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Copilot)
            .unwrap();
        copilot.dispatch_enabled = false;
        let error = format!("{:?}", check(&config).unwrap_err());
        assert!(error.contains("codex"), "{error}");
        let codex = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Codex)
            .unwrap();
        codex.dispatch_enabled = false;
        let pi = config
            .harness_tables
            .iter_mut()
            .find(|t| t.harness == HarnessKind::Pi)
            .unwrap();
        pi.dispatch_enabled = false;
        pi.launch_argv.clear();
        let output = check(&config).unwrap();
        assert_eq!(output.lines().next(), Some("OK 設定可載入"));
        assert!(
            output
                .lines()
                .any(|line| line.contains("WARN") && line.contains("pi")),
            "{output}"
        );
    }

    #[test]
    fn check_config_cli_reports_each_invalid_dispatch_table() {
        use thala_domain::agent::HarnessKind;

        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.harness_tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        let path = directory.path().join("daemon.json");
        let invoke = |config: &DaemonConfig| {
            std::fs::write(&path, serde_json::to_vec(config).unwrap()).unwrap();
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = crate::cli::run_with_output(
                ["admin".into(), "check-config".into()],
                Some(path.as_os_str().to_owned()),
                BTreeMap::new(),
                &mut stdout,
                &mut stderr,
            );
            (
                code,
                String::from_utf8(stdout).unwrap(),
                String::from_utf8(stderr).unwrap(),
            )
        };
        let (code, stdout, stderr) = invoke(&config);
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (0, "OK 設定可載入\n", "")
        );
        let pi = config
            .harness_tables
            .iter_mut()
            .find(|table| table.harness == HarnessKind::Pi)
            .unwrap();
        pi.dispatch_enabled = false;
        pi.launch_argv.clear();
        let (code, stdout, stderr) = invoke(&config);
        assert_eq!(code, 0);
        assert!(stderr.is_empty());
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), Some("OK 設定可載入"));
        assert!(lines
            .next()
            .is_some_and(|line| line.contains("WARN") && line.contains("pi")));
        assert_eq!(lines.next(), None);

        for table in &mut config.harness_tables {
            match table.harness {
                HarnessKind::Copilot => {
                    table.dispatch_enabled = true;
                    table.identity_pointer = None;
                }
                HarnessKind::Codex => {
                    table.dispatch_enabled = true;
                    table.launch_argv.clear();
                }
                _ => {}
            }
        }
        let (code, stdout, stderr) = invoke(&config);
        assert_eq!(code, 3, "{stderr}");
        assert!(stdout.is_empty());
        assert_eq!(stderr.lines().count(), 2);
        assert!(stderr
            .lines()
            .any(|line| line.contains("copilot") && line.contains("identity_pointer")));
        assert!(stderr
            .lines()
            .any(|line| line.contains("codex") && line.contains("靜態檢查")));
    }

    #[test]
    fn init_layout_without_repair_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let error = run(
            &AdminArgs {
                command: AdminCommand::InitLayout { repair: false },
            },
            &config,
            &BTreeMap::new(),
        );
        assert!(matches!(
            error,
            Err(CliError::Rejected("修正只接受 --repair"))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn repair_targets_include_objects_and_import_quarantine() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let targets = repair_targets(&config, (23000, 23000));
        let paths: Vec<_> = targets
            .iter()
            .map(|target| target.path.to_string_lossy().into_owned())
            .collect();
        assert!(paths.iter().any(|path| path.ends_with("objects/pack")));
        assert!(paths.iter().any(|path| path.ends_with("objects/info")));
        assert!(paths.iter().any(|path| path.ends_with(".thala-import")));
        assert!(paths.iter().any(|path| path.ends_with(".git/worktrees")));
    }

    #[test]
    fn closure_label_maps_done_reject_and_other() {
        assert_eq!(closure_label(None), None);
        assert_eq!(closure_label(Some("done")), Some("done"));
        assert_eq!(closure_label(Some("reject")), Some("reject"));
        assert_eq!(closure_label(Some("paused")), Some("other"));
    }

    #[cfg(unix)]
    #[test]
    fn init_layout_repair_refuses_when_not_root() {
        if crate::platform::unix::is_root() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.deployment = DeploymentKind::Container;
        let marker = directory.path().join("state");
        fs::create_dir_all(&marker).unwrap();
        let error = run(
            &AdminArgs {
                command: AdminCommand::InitLayout { repair: true },
            },
            &config,
            &BTreeMap::new(),
        );
        assert!(matches!(
            error,
            Err(CliError::Rejected("init-layout --repair 需要 root"))
        ));
        assert!(marker.is_dir());
    }
}
