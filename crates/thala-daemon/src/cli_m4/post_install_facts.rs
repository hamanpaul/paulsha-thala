//! 安裝後驗證的唯讀事實。
use crate::{cli::CliError, config::DaemonConfig};

#[cfg(unix)]
use serde::{Deserialize, Serialize};

#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IntegrationGateRecord {
    pub target_branch: String,
    pub commit: String,
    pub id: String,
    pub revision: u32,
    pub ship_required: bool,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentParallelismRecord {
    pub cargo_build_jobs: u32,
    pub rust_test_threads: u32,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObjectViolationRecord {
    pub path: String,
    pub reason: String,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObjectStoreRecord {
    pub rule: String,
    pub checked: usize,
    pub violation_count: usize,
    pub violations: Vec<ObjectViolationRecord>,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PostInstallFactsRecord {
    pub integration_gate: IntegrationGateRecord,
    pub gate_timeout_secs: u64,
    pub agent_parallelism: AgentParallelismRecord,
    pub object_store: ObjectStoreRecord,
}

#[cfg(not(unix))]
pub(crate) fn run(_config: &DaemonConfig, _branch: &str) -> Result<String, CliError> {
    Err(CliError::Rejected("post-install-facts 只支援 Linux"))
}

#[cfg(unix)]
pub(crate) fn run(config: &DaemonConfig, branch: &str) -> Result<String, CliError> {
    use crate::config::DeploymentKind;
    use std::path::Path;
    let error = |reason: String| CliError::ConfigRejected(format!("分支 {branch}：{reason}"));
    let git = thala_git::cli::GitCli::open(&config.repo_dir).map_err(|e| error(e.to_string()))?;
    let commit = git
        .resolve_ref(&format!("refs/heads/{branch}"))
        .map_err(|e| error(e.to_string()))?
        .ok_or_else(|| error("分支不存在".into()))?;
    let bytes = git
        .read_blob_at(&commit, ".thala/gates/integration.json")
        .map_err(|e| error(e.to_string()))?
        .ok_or_else(|| error("integration gate 檔案不存在".into()))?;
    let gate: thala_domain::gate::Gate = serde_json::from_slice(&bytes)
        .map_err(|e| error(format!("integration gate 無法解析：{e}")))?;
    if gate.id.as_ref() != "integration" {
        return Err(error("integration gate id 不符".into()));
    }
    gate.validate()
        .map_err(|e| error(format!("integration gate 驗證失敗：{e}")))?;
    let pairs = crate::gate_runner::container_cargo_pairs(false);
    let value = |key: &str| -> Result<u32, CliError> {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.parse().ok())
            .ok_or_else(|| CliError::ConfigRejected(format!("{key} 缺少或不是整數")))
    };
    let container = config.deployment == DeploymentKind::Container;
    let core = if container {
        config
            .core_uid
            .ok_or(CliError::Rejected("容器部署缺少 core_uid"))?
    } else {
        crate::platform::unix::current_uid_gid()
    };
    let (checked, violations) = crate::layout::inspect_object_store(
        &Path::new(&config.repo_dir).join(".git/objects"),
        core,
        container,
    )
    .map_err(|e| CliError::IoAt {
        stage: "objects",
        detail: e.to_string(),
    })?;
    let violation_count = violations.len();
    let record = PostInstallFactsRecord {
        integration_gate: IntegrationGateRecord {
            target_branch: branch.into(),
            commit: commit.to_string(),
            id: gate.id.0,
            revision: gate.revision.0,
            ship_required: gate.ship_required,
        },
        gate_timeout_secs: config.gate_timeout_secs,
        agent_parallelism: AgentParallelismRecord {
            cargo_build_jobs: value("CARGO_BUILD_JOBS")?,
            rust_test_threads: value("RUST_TEST_THREADS")?,
        },
        object_store: ObjectStoreRecord {
            rule: if container {
                "startup_contract"
            } else {
                "owner_write_only"
            }
            .into(),
            checked,
            violation_count,
            violations: violations
                .into_iter()
                .take(20)
                .map(|(path, reason)| ObjectViolationRecord { path, reason })
                .collect(),
        },
    };
    serde_json::to_string(&record).map_err(|_| CliError::Io)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;
    fn test_config(root: &Path, database: &Path) -> DaemonConfig {
        let root = root.to_string_lossy().into_owned();
        let database = database.to_string_lossy().into_owned();
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root,
                "state_db": database,
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": root
            },
            "repo_dir": root,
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
        .expect("deserialize minimal daemon config")
    }

    fn git(root: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            // 背景維護會短暫留下鎖檔，使前後兩份目錄快照不同。
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
            .args(args)
            .current_dir(root)
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fn commit(root: &Path, contents: Option<&str>) {
        let path = root.join(".thala/gates/integration.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if let Some(contents) = contents {
            std::fs::write(&path, contents).unwrap();
        } else if path.exists() {
            std::fs::remove_file(&path).unwrap();
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "fixture", "--allow-empty"]);
    }
    #[test]
    fn branch_facts_round_trip_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "fixture"]);
        let gate = include_str!("../../../../.thala/gates/integration.json");
        commit(root, Some(gate));
        let mut config = test_config(root, &root.join("absent.sqlite"));
        config.gate_timeout_secs = 123;
        use std::os::unix::fs::PermissionsExt;
        let objects = root.join(".git/objects");
        for index in 0..25 {
            let path = objects.join(format!("violation-{index:02}"));
            std::fs::write(&path, b"fixture").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        }
        let nested = objects.join("fixture-nested/deeper");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("object"), b"fixture").unwrap();
        fn snapshot(root: &Path) -> Vec<(std::path::PathBuf, u32)> {
            fn visit(root: &Path, path: &Path, entries: &mut Vec<(std::path::PathBuf, u32)>) {
                let metadata = std::fs::symlink_metadata(path).unwrap();
                entries.push((
                    path.strip_prefix(root).unwrap().to_owned(),
                    metadata.permissions().mode(),
                ));
                if metadata.file_type().is_dir() {
                    for entry in std::fs::read_dir(path).unwrap() {
                        visit(root, &entry.unwrap().path(), entries);
                    }
                }
            }
            let mut entries = Vec::new();
            visit(root, root, &mut entries);
            entries.sort();
            entries
        }
        let database = root.join("absent.sqlite");
        assert!(!database.exists());
        let before = snapshot(root);
        let output = run(&config, "fixture").unwrap();
        assert_eq!(snapshot(root), before);
        assert!(!database.exists());
        println!("SUCCESS_JSON={output}");
        let record: PostInstallFactsRecord = serde_json::from_str(&output).unwrap();
        assert_eq!(record.integration_gate.revision, 4);
        assert_eq!(record.integration_gate.id, "integration");
        assert!(record.integration_gate.ship_required);
        assert_eq!(record.gate_timeout_secs, 123);
        let pairs = crate::gate_runner::container_cargo_pairs(false);
        assert_eq!(
            record.agent_parallelism.cargo_build_jobs.to_string(),
            pairs.iter().find(|p| p.0 == "CARGO_BUILD_JOBS").unwrap().1
        );
        assert_eq!(
            record.agent_parallelism.rust_test_threads.to_string(),
            pairs.iter().find(|p| p.0 == "RUST_TEST_THREADS").unwrap().1
        );
        assert_eq!(record.object_store.rule, "owner_write_only");
        assert_eq!(record.object_store.violation_count, 25);
        assert_eq!(record.object_store.violations.len(), 20);
        assert!(record
            .object_store
            .violations
            .windows(2)
            .all(|p| p[0].path < p[1].path));
        assert_eq!(
            serde_json::from_str::<PostInstallFactsRecord>(
                &serde_json::to_string(&record).unwrap()
            )
            .unwrap(),
            record
        );
        let mut value: serde_json::Value = serde_json::from_str(&output).unwrap();
        value["extra"] = true.into();
        assert!(serde_json::from_value::<PostInstallFactsRecord>(value).is_err());
        let mut value: serde_json::Value = serde_json::from_str(&output).unwrap();
        value["object_store"]["violations"][0]["extra"] = true.into();
        assert!(serde_json::from_value::<PostInstallFactsRecord>(value).is_err());
        let missing = run(&config, "missing").unwrap_err();
        println!("MISSING_ERROR={missing:?}; exit=3");
        assert!(format!("{missing:?}").contains("missing"));
        commit(
            root,
            Some(&gate.replace("\"revision\": 4", "\"revision\": 5")),
        );
        assert_eq!(
            serde_json::from_str::<PostInstallFactsRecord>(&run(&config, "fixture").unwrap())
                .unwrap()
                .integration_gate
                .revision,
            5
        );
        for bad in [
            None,
            Some("{"),
            Some(&gate.replace("\"integration\"", "\"wrong\"")),
        ] {
            commit(root, bad);
            assert!(format!("{:?}", run(&config, "fixture").unwrap_err()).contains("fixture"));
        }
    }
}
