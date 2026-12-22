//! 安裝後驗證的唯讀事實。
use crate::{cli::CliError, config::DaemonConfig};

#[cfg(unix)]
use serde::{Deserialize, Serialize};

#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct IntegrationGate {
    target_branch: String,
    commit: String,
    id: String,
    revision: u32,
    ship_required: bool,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AgentParallelism {
    cargo_build_jobs: u32,
    rust_test_threads: u32,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ObjectViolation {
    path: String,
    reason: String,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ObjectStore {
    rule: String,
    checked: usize,
    violation_count: usize,
    violations: Vec<ObjectViolation>,
}
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PostInstallFacts {
    integration_gate: IntegrationGate,
    gate_timeout_secs: u64,
    agent_parallelism: AgentParallelism,
    object_store: ObjectStore,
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
    let record = PostInstallFacts {
        integration_gate: IntegrationGate {
            target_branch: branch.into(),
            commit: commit.to_string(),
            id: gate.id.0,
            revision: gate.revision.0,
            ship_required: gate.ship_required,
        },
        gate_timeout_secs: config.gate_timeout_secs,
        agent_parallelism: AgentParallelism {
            cargo_build_jobs: value("CARGO_BUILD_JOBS")?,
            rust_test_threads: value("RUST_TEST_THREADS")?,
        },
        object_store: ObjectStore {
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
                .map(|(path, reason)| ObjectViolation { path, reason })
                .collect(),
        },
    };
    serde_json::to_string(&record).map_err(|_| CliError::Io)
}
