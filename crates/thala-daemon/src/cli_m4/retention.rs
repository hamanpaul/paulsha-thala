//! M4 CLI 子命令 `retention`（規格 §11.3；WP13）：唯讀預覽 daemon 下一輪 retention 會清理的項目。
//!
//! 規格沒有定義此子命令的旗標與行為；本實作不刪除任何東西、不寫 DB，只以唯讀連線執行同一套判定，
//! 列出每一類可清理的路徑（daemon 才是唯一的刪除者）。通知 compaction 依 daemon 記憶體內的訂閱
//! cursor 判定，只在 daemon 執行，不在預覽內。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use crate::retention::Category;

/// `thala retention` 的參數（規格未定義旗標）。
#[derive(Debug, clap::Args)]
pub(crate) struct RetentionArgs {}

/// 執行 `thala retention`：唯讀預覽。
pub(crate) fn run(
    args: &RetentionArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let _ = (args, environment);
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)?;
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let mut planned = Vec::new();
    let failures =
        crate::retention::run_pass(&connection, config, now_unix, &mut |category, path| {
            planned.push((category, path.to_path_buf()));
            Ok(())
        });
    Ok(render_plan(&planned, &failures))
}

fn render_plan(
    planned: &[(Category, PathBuf)],
    failures: &[thala_domain::projection::DoctorEntry],
) -> String {
    let mut lines = vec!["retention 預覽（不刪除；由 daemon 執行清理）".to_owned()];
    if planned.is_empty() {
        lines.push("目前沒有可清理的項目".to_owned());
    }
    for (category, path) in planned {
        lines.push(format!("- {}：{}", category.label(), path.display()));
    }
    for failure in failures {
        lines.push(format!("- 無法判定：{}", failure.detail));
    }
    lines.push(format!("共 {} 項可清理", planned.len()));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn s17f_retention_cli_previews_without_deleting() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let database = root.join("state.db");
        drop(thala_store::connection::open_path(&database).unwrap());
        let skill_cache = root.join("cache");
        let unused = skill_cache.join(thala_domain::digest::Digest::of("unused").to_string());
        fs::create_dir_all(&unused).unwrap();
        let config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root.join("state").to_string_lossy(),
                "state_db": database.to_string_lossy(),
                "runtime_root": root.join("runtime").to_string_lossy(),
                "worktree_root": root.join("worktrees").to_string_lossy(),
                "isolation_root": root.join("isolation").to_string_lossy(),
                "job_home_root": root.join("homes").to_string_lossy(),
                "skill_mount_root": root.join("mounts").to_string_lossy(),
                "skills_root": root.join("skills").to_string_lossy(),
                "skill_cache_root": skill_cache.to_string_lossy(),
                "credential_source_home": root.join("credentials").to_string_lossy(),
                "monitor_endpoint": root.join("monitor.sock").to_string_lossy(),
                "release_root": root.join("releases").to_string_lossy(),
                "job_tmp_root": root.join("tmp").to_string_lossy()
            },
            "repo_dir": root.join("repo").to_string_lossy(),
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
        .unwrap();

        let output = run(&RetentionArgs {}, &config, &BTreeMap::new()).unwrap();
        assert!(output.contains("目前沒有可清理的項目"), "{output}");
        assert!(unused.exists());

        let planned = vec![(Category::SkillCache, unused.clone())];
        let rendered = render_plan(&planned, &[]);
        assert!(rendered.contains("skill cache entry"));
        assert!(rendered.ends_with("共 1 項可清理"));
    }
}
