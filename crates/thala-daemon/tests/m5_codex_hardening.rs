#![cfg(feature = "test-support")]
//! F-CDX2：codex 出貨表 `config_files` 範本對上 SP1 結論。
//! 少一鍵、多了 `mcp_servers`、`env_pointer` 改名，或 SP1 表缺可繞過欄，本測試轉紅。

mod common;

use std::collections::BTreeMap;
use std::path::Path;

#[cfg(target_os = "linux")]
use std::{collections::BTreeSet, process::Command};

use thala_daemon::agents::{load_harness_command_tables, HarnessCommandTable};
use thala_daemon::config::DeploymentKind;
use thala_domain::agent::HarnessKind;
use thala_domain::job::JobRef;

/// WP10-0 定案的 `CODEX_HOME` 縱深範本。強制層是 `/etc/codex/requirements.toml`；
/// 這裡只關 features，且不含 MCP 段與 projects 信任。
const CODEX_HOME_TEMPLATE: &str = "\
[features]
plugins = false
remote_plugin = false
apps = false
hooks = false
plugin_sharing = false
";

#[test]
fn m5_cdx2_config_keys_match_spike_findings_plugin_and_mcp_disabled() {
    let harness_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("harness");
    let tables = load_harness_command_tables(&harness_dir).expect("load shipped harness tables");
    let codex = tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("codex harness table");
    assert_eq!(
        codex.config_files.len(),
        1,
        "codex config_files must be one entry"
    );
    let file = &codex.config_files[0];
    assert_eq!(file.path, "config.toml");
    assert_eq!(file.env_pointer.as_deref(), Some("CODEX_HOME"));
    assert_eq!(
        file.deployments,
        vec![DeploymentKind::Local, DeploymentKind::Container]
    );
    assert_eq!(file.contents, CODEX_HOME_TEMPLATE);
    for assignment in ["plugins = false", "remote_plugin = false", "apps = false"] {
        assert!(
            file.contents.lines().any(|line| line.trim() == assignment),
            "template missing line {assignment}"
        );
    }
    assert!(
        !file.contents.contains("mcp_servers"),
        "clearing MCP is omission of the section, not an mcp_servers key"
    );
    assert!(
        !file.contents.contains("[projects"),
        "template must not grant project trust"
    );

    let spikes_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/m5-spikes.md");
    let spikes = std::fs::read_to_string(&spikes_path).expect("read m5-spikes.md");
    let section = sp1_section(&spikes);
    assert!(
        section.contains("features.plugins=false") || section.contains("plugins = false"),
        "SP1 must record plugins disabled"
    );
    for needle in ["remote_plugin", "apps", "CODEX_HOME"] {
        assert!(section.contains(needle), "SP1 missing {needle}");
    }
    assert_sp1_bypass_column(section);
}

/// Generate and load the image-owned config in a temporary directory. Never reads or writes the
/// invoking user's Codex configuration or HOME.
#[cfg(target_os = "linux")]
fn generated_container_config() -> (tempfile::TempDir, thala_daemon::config::DaemonConfig) {
    generated_container_config_with_acceptance(None)
}

#[cfg(target_os = "linux")]
fn generated_container_config_with_acceptance(
    acceptance: Option<serde_json::Value>,
) -> (tempfile::TempDir, thala_daemon::config::DaemonConfig) {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = Command::new("python3");
    command
        .arg(root.join("docker/generate-default-config.py"))
        .arg(root.join("crates/thala-daemon/harness"))
        .arg(&output);
    if let Some(acceptance) = acceptance {
        let path = temp.path().join("codex-acceptance.json");
        std::fs::write(&path, acceptance.to_string()).unwrap();
        command.arg("--codex-acceptance").arg(path);
    }
    let result = command.output().expect("run container config generator");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).expect("generated config loads");
    (temp, config)
}

/// WP10-10：只有完整登記可翻派工閘與 luna tier；壞檔不得沿用出貨表的 true。
#[cfg(target_os = "linux")]
#[test]
fn m5_cdx5_generator_requires_complete_codex_acceptance() {
    use serde_json::{json, Value};
    use thala_domain::capability::{CapabilityTierKind, ReviewerTierRuleKind};
    let temp = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let acceptance = temp.path().join("codex-acceptance.json");
    let output = temp.path().join("daemon.json");
    let valid = json!({
        "rc_build_id": "ab".repeat(32), "f_cdx4": "Pass", "uid_recheck": "Pass",
        "f_egr9": "Pass", "evidence_digest": "cd".repeat(32),
        "registered_by": "orchestrator", "registered_at": "2026-11-06T06:45:00+08:00"
    });
    let mut cases = vec![
        ("missing".to_owned(), None, false),
        ("valid".to_owned(), Some(valid.clone()), true),
        ("not object".to_owned(), Some(Value::Null), false),
    ];
    for key in valid.as_object().unwrap().keys() {
        let mut value = valid.clone();
        value.as_object_mut().unwrap().remove(key);
        cases.push((format!("missing {key}"), Some(value), false));
        let mut value = valid.clone();
        value[key] = json!(" ");
        cases.push((format!("empty {key}"), Some(value), false));
    }
    for key in ["f_cdx4", "uid_recheck", "f_egr9"] {
        let mut value = valid.clone();
        value[key] = json!("Fail");
        cases.push((format!("failed {key}"), Some(value), false));
    }
    for (label, value, enabled) in cases {
        if let Some(value) = value {
            std::fs::write(&acceptance, value.to_string()).unwrap();
        } else if acceptance.exists() {
            std::fs::remove_file(&acceptance).unwrap();
        }
        let result = Command::new("python3")
            .arg(root.join("docker/generate-default-config.py"))
            .arg(root.join("crates/thala-daemon/harness"))
            .arg(&output)
            .arg("--codex-acceptance")
            .arg(&acceptance)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{label}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let config = thala_daemon::config::load_config(&output).unwrap();
        assert_eq!(
            config
                .harness_tables
                .iter()
                .find(|t| t.harness == HarnessKind::Codex)
                .unwrap()
                .dispatch_enabled,
            enabled,
            "{label}"
        );
        assert_eq!(
            config.reviewer_tier_rule,
            ReviewerTierRuleKind::ReviewerAboveBuilder
        );
        let entries = config.capability_tiers.unwrap().entries;
        // tier 表改由 config/scheduling.json 推導：codex 條目與驗收無關，派工開關由 harness 表決定。
        let codex: Vec<_> = entries
            .iter()
            .filter(|e| e.agent_model.harness == "codex")
            .collect();
        assert_eq!(codex.len(), 3, "{label}");
        let luna = codex
            .iter()
            .find(|e| e.agent_model.model == "gpt-6-luna")
            .unwrap();
        assert_eq!(luna.tier, CapabilityTierKind::Tier1);
        let mut tier3: Vec<_> = entries
            .iter()
            .filter(|e| e.tier == CapabilityTierKind::Tier3)
            .map(|e| e.agent_model.model.as_str())
            .collect();
        tier3.sort_unstable();
        assert_eq!(tier3, ["claude-opus-5-5", "gpt-6.1-sol"]);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn m5_cdx3_container_codex_argv_still_danger_full_access_no_other_relaxation() {
    let (_temp, config) = generated_container_config();
    let codex = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("codex harness table");
    let argv = &codex.launch_argv;
    let sandbox_flags: Vec<_> = argv
        .windows(2)
        .filter(|pair| pair[0] == "--sandbox")
        .collect();
    assert_eq!(sandbox_flags.len(), 1, "{argv:?}");
    assert_eq!(sandbox_flags[0][1], "danger-full-access", "{argv:?}");
    assert!(!argv.iter().any(|arg| arg == "workspace-write"), "{argv:?}");
    assert!(
        !argv.iter().any(|arg| arg.contains("dangerously-bypass")),
        "{argv:?}"
    );
    assert_eq!(
        &argv[..7],
        [
            "exec",
            "--disable",
            "plugins",
            "--disable",
            "remote_plugin",
            "--disable",
            "apps"
        ],
        "Codex feature shutdown flags must follow exec: {argv:?}"
    );
    assert_eq!(argv.last().map(String::as_str), Some("-"), "{argv:?}");

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let common = std::fs::read_to_string(root.join("scripts/container/thala-ctl.d/common.sh"))
        .expect("read container runtime arguments");
    assert!(common.lines().any(|line| line.trim() == "--cap-drop=ALL"));
    assert!(common
        .lines()
        .any(|line| line.trim() == "--security-opt no-new-privileges"));
    let cap_adds: BTreeSet<_> = common
        .lines()
        .filter_map(|line| line.trim().strip_prefix("--cap-add="))
        .collect();
    assert_eq!(
        cap_adds,
        [
            "DAC_OVERRIDE",
            "SETUID",
            "SETGID",
            "CHOWN",
            "FOWNER",
            "KILL"
        ]
        .into_iter()
        .collect()
    );
    for forbidden in ["--privileged", "seccomp=unconfined", "apparmor=unconfined"] {
        assert!(!common.contains(forbidden), "unsafe setting {forbidden}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn m5_codex_container_dispatch_disabled_until_cdx4_evidence() {
    let (_temp, config) = generated_container_config();
    let mut config = config;
    let codex_config_files = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("container codex harness table")
        .config_files
        .clone();
    assert!(
        !config
            .harness_tables
            .iter()
            .find(|table| table.harness == HarnessKind::Codex)
            .expect("container codex harness table")
            .dispatch_enabled,
        "container codex must ship stopped"
    );
    assert_eq!(
        thala_daemon::harness_config::codex_container_dispatch_readiness(&config, None, None),
        (
            thala_domain::trial::ReadinessOutcomeKind::Note,
            "容器 codex 停派至 RC 驗收登記並凍結 FullWithCodex（m5-owner-69）".to_owned()
        )
    );

    config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("container codex harness table")
        .dispatch_enabled = true;
    assert_eq!(
        thala_daemon::harness_config::codex_container_dispatch_readiness(&config, None, None),
        (
            thala_domain::trial::ReadinessOutcomeKind::Fail,
            "容器 codex 驗收登記並凍結 FullWithCodex 前不得派工（I-CX2、m5-owner-69）".to_owned()
        ),
        "enabled codex must fail closed before the evidence gate"
    );
    config
        .harness_tables
        .retain(|table| table.harness != HarnessKind::Codex);
    assert_eq!(
        thala_daemon::harness_config::codex_container_dispatch_readiness(&config, None, None),
        (
            thala_domain::trial::ReadinessOutcomeKind::Note,
            "容器 codex 停派至 RC 驗收登記並凍結 FullWithCodex（m5-owner-69）".to_owned()
        ),
        "missing codex table must remain stopped"
    );

    let shipped_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("harness");
    let shipped = load_harness_command_tables(&shipped_dir).expect("load shipped tables");
    let shipped_codex = shipped
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("shipped codex harness table");
    assert!(
        shipped_codex.dispatch_enabled,
        "Local codex remains enabled"
    );
    assert_eq!(
        codex_config_files, shipped_codex.config_files,
        "container transform preserves codex config_files"
    );
    let (_accepted_temp, accepted) =
        generated_container_config_with_acceptance(Some(serde_json::json!({
            "rc_build_id": "ab".repeat(32), "f_cdx4": "Pass", "uid_recheck": "Pass",
            "f_egr9": "Pass", "evidence_digest": "cd".repeat(32),
            "registered_by": "orchestrator", "registered_at": "2026-11-06T06:45:00+08:00"
        })));
    assert!(
        accepted
            .harness_tables
            .iter()
            .find(|t| t.harness == HarnessKind::Codex)
            .unwrap()
            .dispatch_enabled
    );
    // RC 啟用前已載入原表；啟用後不能以相同 revision 換 body（store 會 REFUSED）。
    let runtime = common::TestRuntime::new().unwrap();
    let state = common::cli::config(&runtime).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&state.paths.state_db)).unwrap();
    thala_store::write::record_capability_tier_set(
        &connection,
        config.capability_tiers.as_ref().unwrap(),
        1,
    )
    .unwrap();
    thala_store::write::record_capability_tier_set(
        &connection,
        accepted.capability_tiers.as_ref().unwrap(),
        2,
    )
    .expect("accepted codex tier table must load after the default tier table");
}

fn sp1_section(document: &str) -> &str {
    let start = document
        .find("## SP1")
        .expect("m5-spikes.md must contain ## SP1");
    let remainder = &document[start..];
    let next = remainder[3..]
        .find("## ")
        .map(|offset| offset + 3)
        .unwrap_or(remainder.len());
    &remainder[..next]
}

fn assert_sp1_bypass_column(section: &str) {
    let mut rows = section
        .lines()
        .filter(|line| line.trim_start().starts_with('|'));
    let header = rows.next().expect("SP1 must contain a markdown table");
    assert!(
        header.contains("覆寫是否可被 agent 繞過"),
        "SP1 table header missing the bypass column"
    );
    let mut data_rows = 0_usize;
    for row in rows {
        if is_separator_row(row) {
            continue;
        }
        data_rows += 1;
        let last = markdown_last_cell(row);
        assert!(
            !last.is_empty(),
            "SP1 data row has an empty bypass cell: {row}"
        );
    }
    assert!(data_rows > 0, "SP1 table has no data rows");
}

fn is_separator_row(row: &str) -> bool {
    let cells = markdown_cells(row);
    !cells.is_empty()
        && cells
            .iter()
            .all(|cell| cell.chars().all(|c| matches!(c, '-' | ':')))
}

fn markdown_last_cell(row: &str) -> &str {
    markdown_cells(row).last().copied().unwrap_or("")
}

fn markdown_cells(row: &str) -> Vec<&str> {
    row.trim()
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}

fn render_codex_argv(table: &HarnessCommandTable) -> (Vec<String>, String) {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        table.launch_argv.clone(),
        BTreeMap::new(),
        None,
    );
    let argv = thala_daemon::agents::adapter_for(HarnessKind::Codex, false, table)
        .unwrap()
        .launch_argv(&launch, "unused-prompt.md")
        .unwrap();
    (argv, launch.job_home)
}

fn sandbox_values(argv: &[String]) -> Vec<&str> {
    argv.windows(2)
        .filter(|pair| pair[0] == "--sandbox")
        .map(|pair| pair[1].as_str())
        .collect()
}

#[test]
fn m5_local_deployment_codex_config_unchanged() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    assert_eq!(
        config.deployment,
        DeploymentKind::Local,
        "default daemon config must be Local deployment"
    );

    let codex_table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("codex table in daemon config");

    // (1) render argv: --sandbox workspace-write and --add-dir <job_home> remain, no --disable
    let (argv, home) = render_codex_argv(codex_table);
    assert_eq!(
        sandbox_values(&argv),
        ["workspace-write"],
        "Local deployment codex sandbox must be workspace-write: {argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--add-dir", home.as_str()]),
        "Local deployment codex argv must contain --add-dir <job_home>: {argv:?}"
    );
    assert!(
        !argv.iter().any(|arg| arg == "--disable"),
        "Local deployment codex argv must not contain --disable: {argv:?}"
    );

    // (2) 出貨表允許 Local 物化設定檔
    let job = JobRef {
        job: thala_domain::ids::JobId::from("local-codex-job"),
        attempt: 1,
    };
    let job_home =
        Path::new(&config.paths.job_home_root).join(format!("{}@{}", job.job, job.attempt));
    let written = thala_daemon::harness_config::write_job_config_files(
        &config,
        codex_table,
        &job,
        &job_home,
        None,
    )
    .expect("write_job_config_files must succeed");
    let root =
        std::path::absolute(thala_daemon::harness_config::config_root_for(&config, &job)).unwrap();
    assert_eq!(
        written,
        Some(("CODEX_HOME".into(), root.display().to_string()))
    );
    assert_eq!(
        std::fs::read_to_string(root.join("config.toml")).unwrap(),
        codex_table.config_files[0].contents
    );

    // (3) Local launch test flow: launch.json env must not contain CODEX_HOME
    let credential_path = codex_table
        .credential_files
        .first()
        .expect("Codex table pins a credential file")
        .clone();
    let credential_source = Path::new(&config.paths.credential_source_home).join(&credential_path);
    std::fs::create_dir_all(credential_source.parent().unwrap()).unwrap();
    std::fs::write(&credential_source, b"test-only fake credential").unwrap();

    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
        }))
        .unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );

    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-local-codex").build();
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let discovery = thala_domain::agent::DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: thala_domain::agent::LoginState::LoggedIn,
        quota_readable: false,
        skill_support: thala_domain::agent::SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now.saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let launched_job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery.clone(),
        None,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-local-codex",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert!(refresh.is_empty());
    assert_eq!(process_tree.spawn_count(), 1);
    for wrapper in &mut wrappers {
        let _ = wrapper.wait();
    }
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join(format!(
        "job-{}@{}",
        launched_job.r#ref.job, launched_job.r#ref.attempt
    ));
    let launch_record: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    // Local deployment launch.json env must not contain CODEX_HOME
    assert!(
        !launch_record.env.contains_key("CODEX_HOME"),
        "Local deployment launch.json env must not contain CODEX_HOME: {:?}",
        launch_record.env
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the CI persona users"]
fn m5_cdx1_job_config_written_root_owned_readonly_before_launch() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    assert!(
        thala_daemon::platform::unix::is_root(),
        "requires root and the CI persona users"
    );

    let runtime = common::TestRuntime::new_root_mode().expect("root-mode runtime");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    config.deployment = DeploymentKind::Container;
    // The lease UID must be able to traverse the runtime ancestor to reach CODEX_HOME; the
    // per-job config root itself remains root-owned and enforces the tested write boundary.
    std::fs::set_permissions(
        &config.paths.runtime_root,
        std::fs::Permissions::from_mode(0o711),
    )
    .expect("make runtime ancestor traversable to the lease UID");

    let tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))
    .expect("shipped harness tables");
    let codex_table = tables
        .iter()
        .find(|t| t.harness == HarnessKind::Codex)
        .expect("codex table");

    let job = JobRef {
        job: thala_domain::ids::JobId::from("cdx1-root-job"),
        attempt: 1,
    };
    let job_home =
        Path::new(&config.paths.job_home_root).join(format!("{}@{}", job.job, job.attempt));
    std::fs::create_dir_all(&job_home).expect("create job_home");
    thala_daemon::platform::unix::set_owner(&job_home, common::TEST_JOB_UID, common::TEST_JOB_GID)
        .expect("chown job_home to lease uid:gid");
    std::fs::set_permissions(&job_home, std::fs::Permissions::from_mode(0o700))
        .expect("chmod job_home");

    let lease = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    let written = thala_daemon::harness_config::write_job_config_files(
        &config,
        codex_table,
        &job,
        &job_home,
        lease,
    )
    .expect("write_job_config_files with lease")
    .expect("container codex returns env pointer");

    assert_eq!(written.0, "CODEX_HOME");
    let root = thala_daemon::harness_config::config_root_for(&config, &job);
    let parent = root.parent().expect("config parent dir").to_path_buf();
    let config_path = root.join("config.toml");
    let lease_created_root = parent.join("lease-created-root");
    assert!(
        matches!(
            std::fs::symlink_metadata(&lease_created_root),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ),
        "lease-created root target must not exist before the permission check"
    );

    // config.toml metadata: uid == 0, gid == 0, mode & 0o7777 == 0o444
    let config_meta = std::fs::symlink_metadata(&config_path).expect("config.toml metadata");
    assert_eq!(config_meta.uid(), 0, "config.toml uid must be 0 (root)");
    assert_eq!(config_meta.gid(), 0, "config.toml gid must be 0 (root)");
    assert_eq!(
        config_meta.mode() & 0o7777,
        0o444,
        "config.toml mode & 0o7777 must be 0444"
    );

    // root metadata: uid == 0, has sticky bit
    let root_meta = std::fs::symlink_metadata(&root).expect("root dir metadata");
    assert_eq!(root_meta.uid(), 0, "root directory uid must be 0 (root)");
    assert_ne!(
        root_meta.mode() & 0o1000,
        0,
        "root directory must have sticky bit (mode was {:o})",
        root_meta.mode() & 0o7777
    );

    // Run as lease UID/GID to verify that config cannot be modified or replaced
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
        move || {
            // (a) 以寫入模式開 config.toml
            match std::fs::OpenOptions::new().write(true).open(&config_path) {
                Ok(_) => {
                    return Err(std::io::Error::other(
                        "(a) opening config.toml for write succeeded unexpectedly",
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "(a) opening config.toml for write returned {e:?}, expected PermissionDenied"
                    )));
                }
            }

            // (b) 刪除 config.toml
            match std::fs::remove_file(&config_path) {
                Ok(_) => {
                    return Err(std::io::Error::other(
                        "(b) deleting config.toml succeeded unexpectedly",
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "(b) deleting config.toml returned {e:?}, expected PermissionDenied"
                    )));
                }
            }

            // (c) 改名 config.toml
            let renamed_config = root.join("config.toml.bak");
            match std::fs::rename(&config_path, &renamed_config) {
                Ok(_) => {
                    return Err(std::io::Error::other(
                        "(c) renaming config.toml succeeded unexpectedly",
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "(c) renaming config.toml returned {e:?}, expected PermissionDenied"
                    )));
                }
            }

            // (d) 改名根目錄
            let renamed_root = parent.join("renamed-root");
            match std::fs::rename(&root, &renamed_root) {
                Ok(_) => {
                    return Err(std::io::Error::other(
                        "(d) renaming root directory succeeded unexpectedly",
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "(d) renaming root directory returned {e:?}, expected PermissionDenied"
                    )));
                }
            }

            // (e) 在 root 擁有、不可由租約 UID 寫入的父目錄建立不存在的 sibling。
            match std::fs::create_dir(&lease_created_root) {
                Ok(_) => {
                    return Err(std::io::Error::other(
                        "(e) creating a new root sibling in parent succeeded unexpectedly",
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "(e) creating a new root sibling in parent returned {e:?}, expected PermissionDenied"
                    )));
                }
            }

            // 對照組：同一租約 UID 在根目錄內新建 sessions/ 成功
            let sessions = root.join("sessions");
            std::fs::create_dir(&sessions)?;

            // 對照組：改自己 job_home 下的檔成功
            let own_file = job_home.join("own_canary.txt");
            std::fs::write(&own_file, b"initial")?;
            std::fs::write(&own_file, b"modified")?;

            Ok(())
        },
    )
    .expect("lease UID actions on root config must fail with PermissionDenied and control actions must succeed");
}

#[cfg(target_os = "linux")]
#[test]
fn m5_cdx5_host_collector_reads_registration_from_frozen_union() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let work = temp.path().join("work");
    let exit = temp.path().join("docs/m5-exit");
    for path in [&home, &work.join("in"), &exit] {
        std::fs::create_dir_all(path).unwrap();
    }
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl.d/m5.sh");
    let collect = || {
        let result = Command::new("bash")
            .args([
                "-c",
                "source \"$1\"; thala_ctl_m5_write_facts \"$2\"",
                "m5-test",
            ])
            .arg(&script)
            .arg(&work)
            .current_dir(temp.path())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let freeze = exit.join("freeze.json");
    let acceptance = exit.join("codex-acceptance.json");
    std::fs::write(
        &freeze,
        json!({"route_version": "full", "measurement_input":{"required_routes":[{"harness":"codex","model":"fixture-codex"}]}}).to_string(),
    )
    .unwrap();
    assert!(collect().get("codex_acceptance").is_none());
    std::fs::write(&acceptance, "{bad json").unwrap();
    assert_eq!(collect()["codex_acceptance"], "invalid");
    let valid = json!({"rc_build_id": "ab".repeat(32), "f_cdx4": "Pass", "uid_recheck": "Pass", "f_egr9": "Pass",
        "evidence_digest": "cd".repeat(32), "registered_by": "orchestrator", "registered_at": "2026-11-06T06:45:00+08:00"});
    std::fs::write(&acceptance, valid.to_string()).unwrap();
    assert_eq!(collect()["codex_acceptance"], valid);
    for route in ["full", "no_copilot", "full_with_codex"] {
        std::fs::write(&freeze, json!({"route_version": route}).to_string()).unwrap();
        assert!(collect().get("codex_acceptance").is_none());
        std::fs::write(&freeze, json!({"route_version":route,"measurement_input":{"required_routes":[{"harness":"codex","model":"fixture-codex"}]}}).to_string()).unwrap();
        assert_eq!(collect()["codex_acceptance"], valid);
    }
}
