use super::cortex_disable_exec::{HostOpsPort, SystemHostOpsPort};

#[test]
fn import_probe_disables_bytecode_cache() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("python");
    let log = temp.path().join("arguments");
    super::test_exec::write_executable_without_write_fd(&script, &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display()));
    let mut host = SystemHostOpsPort::new("systemctl", temp.path(), vec![]);
    assert!(host
        .import_succeeds(script.to_str().unwrap(), "example_probe")
        .unwrap());
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args.starts_with("-I\n-B\n-c\n"), "{args}");
}

#[test]
fn import_probe_failure_keeps_isolation_flags() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("python");
    let log = temp.path().join("arguments");
    super::test_exec::write_executable_without_write_fd(&script, &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n", log.display()));
    let mut host = SystemHostOpsPort::new("systemctl", temp.path(), vec![]);
    assert!(!host
        .import_succeeds(script.to_str().unwrap(), "example_probe")
        .unwrap());
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args.starts_with("-I\n-B\n-c\n"), "{args}");
}

#[test]
fn disable_observation_rejects_invalid_inventory_before_host_access() {
    let temp = tempfile::tempdir().unwrap();
    let inventory = super::cortex_disable::DisableInventoryRecord {
        schema_version: 0,
        entries: vec![],
        protected_paths: vec![],
        content_checks: vec![],
        legacy_command_fragments: vec![],
        migrated_since_unix: 0,
        cortex_command_marker: "0123456789abcdef0123456789abcdef".into(),
    };
    let mut host = SystemHostOpsPort::new(temp.path().join("systemctl"), temp.path(), vec![]);
    assert!(super::cortex_disable_exec::observe_disabled(
        &inventory,
        &mut host,
        &Default::default(),
    )
    .is_err());
}

#[test]
fn removal_observation_reads_identity_without_changing_file() {
    use super::cortex_removal::{RemovalActionRecord, RemovalStepRecord};
    use super::cortex_removal_exec::{observe_removal, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("item");
    std::fs::write(&path, b"example").unwrap();
    let entry = serde_json::from_value(serde_json::json!({
        "path": path.to_str().unwrap(), "kind": "file"
    }))
    .unwrap();
    let step = RemovalStepRecord {
        id: "item".into(),
        path: path.clone(),
        anchor: temp.path().to_path_buf(),
        entry,
        action: RemovalActionRecord::Remove,
    };
    let before = std::fs::metadata(&path).unwrap();
    let root = super::rooted::Root::open(temp.path()).unwrap();
    let facts = root.observe("item", true).unwrap();
    let observation = observe_removal(
        &step,
        facts,
        &GitTrackedFilesPort,
        temp.path().to_str().unwrap(),
    )
    .unwrap();
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(observation.inode, Some(before.ino()));
    assert_eq!(
        (before.ino(), before.len(), before.mtime()),
        (after.ino(), after.len(), after.mtime())
    );
}

#[test]
fn removal_observation_reports_replaced_file_identity() {
    use super::cortex_removal::{
        judge_removal, RemovalActionRecord, RemovalIdentityRecord, RemovalJudgmentRecord,
        RemovalStepRecord,
    };
    use super::cortex_removal_exec::{observe_removal, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("item");
    std::fs::write(&path, b"first").unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let expected = RemovalIdentityRecord {
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    let entry = serde_json::from_value(serde_json::json!({
        "path": path.to_str().unwrap(), "kind": "file"
    }))
    .unwrap();
    let step = RemovalStepRecord {
        id: "item".into(),
        path: path.clone(),
        anchor: temp.path().to_path_buf(),
        entry,
        action: RemovalActionRecord::Remove,
    };
    let replacement = temp.path().join("replacement");
    std::fs::write(&replacement, b"second").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    let root = super::rooted::Root::open(temp.path()).unwrap();
    let facts = root.observe("item", true).unwrap();
    let home = temp.path().to_str().unwrap();
    let observation = observe_removal(&step, facts, &GitTrackedFilesPort, home).unwrap();
    assert!(matches!(
        judge_removal(
            &step.entry,
            Some(&expected),
            &observation,
            false,
            false,
            false,
            home
        )
        .unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    assert_eq!(std::fs::read(path).unwrap(), b"second");
}

// ---- 演練報告：暫存 HOME、假腳本與唯讀驗證 ----

use super::cortex_writers::WriterProbePort;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

struct QuietWriter;
impl WriterProbePort for QuietWriter {
    fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
        Ok(None)
    }
    fn proc_locks(&self) -> Result<String, String> {
        Ok(String::new())
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn list_units(&self, _: bool) -> Result<String, String> {
        Ok(String::new())
    }
}

fn random_hex() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

struct Fixture {
    // 保持暫存目錄存活。
    _dir: tempfile::TempDir,
    world: PathBuf,
    home: PathBuf,
    logs: PathBuf,
    tools: PathBuf,
    config: PathBuf,
    digest: String,
    oid: String,
}

const GIT_PATH: &str = "/usr/bin:/bin";

fn git(home: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_clear()
        .env("PATH", GIT_PATH)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args(args)
        .current_dir(home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn script(path: &Path, body: &str) {
    super::test_exec::write_executable_without_write_fd(path, &format!("#!/bin/sh\n{body}"));
}

impl Fixture {
    fn new() -> Self {
        Self::with_post_install(None)
    }

    fn with_post_install(post_install: Option<serde_json::Value>) -> Self {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        let home = world.join("owner");
        let tools = world.join("tools");
        let logs = dir.path().join("logs");
        for path in [&home, &tools, &logs, &home.join("items"), &home.join("prog")] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::create_dir(world.join("coordinator")).unwrap();
        std::fs::write(
            world.join("coordinator/jobs.json"),
            br#"{"schema_version":2,"jobs":[],"slices":[],"workflows":[],"legacy_records":{}}"#,
        )
        .unwrap();
        std::fs::write(home.join("items/file"), b"sample").unwrap();
        symlink("file", home.join("items/link")).unwrap();
        std::fs::write(home.join("prog/module"), b"x").unwrap();
        std::fs::write(home.join("jobs"), b"{}").unwrap();
        git(&home, &["init", "-q", "repo"]);
        git(&home, &["-C", "repo", "commit", "--allow-empty", "-qm", "fixture"]);
        git(&home, &["-C", "repo", "update-ref", "refs/rehearse/test", "HEAD"]);
        git(&home, &["-C", "repo", "worktree", "add", "--detach", "../tree"]);
        let oid = git(&home, &["-C", "repo", "rev-parse", "HEAD"]);
        let log = |name: &str| logs.join(name).display().to_string();
        script(
            &tools.join("systemctl"),
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *show*) printf 'UnitFileState=enabled\\nActiveState=active\\nMainPID=0\\n';; esac\n",
                log("systemctl")
            ),
        );
        script(
            &tools.join("python"),
            &format!("printf '%s\\n' \"$*\" >> '{}'\necho 'noise on stdout'\n", log("python")),
        );
        let inventory = r#"{"intake_closed":false,"intake_gate":null,"release_switch_open":true,"open_claims":[],"active_attempts":[],"unreconciled_git_operations":[],"merge_queue_entries":[],"closed_claims":[],"candidate_refs":[],"ship_refs":[],"git_refs":[],"min_retain_until_unix":null}"#;
        script(
            &tools.join("docker"),
            &format!(
                "printf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in\n*retire-inventory*) if [ -e '{flag}' ]; then echo 'synthetic failure' >&2; exit 1; fi; printf '%s' '{inventory}';;\n*State.Running*) echo true;;\n*RestartPolicy.Name*) echo always;;\nesac\n",
                log = log("docker"),
                flag = logs.join("fail-inventory").display(),
            ),
        );
        let entry = |path: &str, kind: &str, id: Option<&str>| {
            serde_json::json!({
                "path": path, "kind": kind, "git_item": id, "ownership_evidence": "test",
                "users": [{"user": "test", "evidence": "test"}], "expected_identity": "test",
                "delete_preconditions": "test", "removal_step": "10", "absence_check": "test"
            })
        };
        let marker = random_hex();
        let fragment = random_hex();
        let unit = format!("unit-{}.service", random_hex());
        let hook = serde_json::json!({
            "block_method": "test", "applicable_identities": "test", "verify_method": "test"
        });
        let mut draft = serde_json::json!({
            "retire": {
                "docker": tools.join("docker"), "git": "/synthetic/git", "backup_dir": "backup",
                "container": "old-box", "volumes": ["old-volume"], "exec_user": "runner",
                "daemon_config": "config", "thala_cli": "tool", "core_bin": "core",
                "repo_dir": "repo", "preserve_dir": world.join("preserve"),
                "stop_timeout_secs": 1, "consumer_links": []
            },
            "readback_samples": 1, "instance": "test", "systemctl": tools.join("systemctl"),
            "copy_roots": [home],
            "adapter": {
                "home": home,
                "disable_inventory": {
                    "schema_version": 1,
                    "entries": [
                        {"id": "service", "entrypoint": hook, "kind": {"kind": "user_service", "unit": unit, "wants": null}},
                        {"id": "copy", "entrypoint": hook, "kind": {"kind": "program_copy", "path": "~/prog", "directory": true}}
                    ],
                    "protected_paths": [], "content_checks": [],
                    "legacy_command_fragments": [fragment], "migrated_since_unix": 0,
                    "cortex_command_marker": marker
                },
                "probes": {"~/prog": [tools.join("python"), "example_module"]},
                "authority_roots": [{"coordinator": world.join("coordinator"), "control": "None"}],
                "absent_roots": [world.join("never-created")],
                "inventory": {"schema_version": 1, "entries": [
                    entry("~/items", "directory", None),
                    entry("~/items/file", "file", None),
                    entry("~/items/link", "symlink", None),
                    entry("~/prog", "directory", None),
                    entry("~/repo", "directory", Some("clone")),
                    entry("~/tree", "worktree", Some("tree")),
                    entry("refs/rehearse/test", "git_ref", Some("ref"))
                ]},
                "identities": {},
                "git": {"schema_version": 1,
                    "refs": [{"id": "ref", "common_dir": "~/repo/.git", "repo_slug": "repo", "ref_name": "refs/rehearse/test", "oid": "", "evidence": "test"}],
                    "worktrees": [{"id": "tree", "common_dir": "~/repo/.git", "path": "~/tree", "metadata": "tree", "head_oid": "", "prunable": true, "evidence": "test"}],
                    "clones": [{"id": "clone", "path": "~/repo", "common_dir": "~/repo/.git", "jobs_path": "~/jobs", "field": "worktree", "value": "~/repo"}]
                },
                "restart_period_secs": 1
            }
        });
        if let Some(value) = post_install {
            draft["post_install"] = value;
        }
        let draft_path = dir.path().join("draft.json");
        std::fs::write(&draft_path, serde_json::to_vec(&draft).unwrap()).unwrap();
        let config = world.join("frozen.json");
        let digest = super::cortex_freeze::freeze(&draft_path, &config, Some(std::ffi::OsStr::new(GIT_PATH))).unwrap();
        Self { _dir: dir, world, home, logs, tools, config, digest, oid }
    }

    fn report(&self) -> serde_json::Value {
        let (config, digest) = super::host::read_cortex_config(&self.config).unwrap();
        assert_eq!(digest, self.digest);
        let mut host = SystemHostOpsPort::new(
            config.systemctl.clone(),
            config.adapter.home.clone(),
            config.copy_roots.clone(),
        );
        let mut retire = super::retire_ports::DockerRetireHostPort {
            config: config.retire.clone(),
            environment: BTreeMap::new(),
            inventory_cache: None,
            bundle_cache: None,
        };
        super::cortex_rehearse::rehearse(
            &config,
            &digest,
            &mut host,
            &QuietWriter,
            &super::cortex_git_exec::CommandGitPort,
            &super::cortex_removal_exec::GitTrackedFilesPort,
            &mut retire,
        )
    }

    fn log(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.logs.join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// 路徑、種類、大小、mtime 與 inode 的完整快照。
fn tree(root: &Path) -> BTreeMap<PathBuf, (bool, u64, i64, i64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fn walk(path: &Path, out: &mut BTreeMap<PathBuf, (bool, u64, i64, i64, u64)>) {
        let meta = std::fs::symlink_metadata(path).unwrap();
        out.insert(
            path.to_path_buf(),
            (meta.is_dir(), meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ino()),
        );
        if meta.is_dir() {
            for child in std::fs::read_dir(path).unwrap() {
                walk(&child.unwrap().path(), out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

fn blocking(report: &serde_json::Value) -> Vec<String> {
    report["blocking"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn normal_report_is_complete_and_read_only() {
    let fixture = Fixture::new();
    let before = tree(&fixture.world);
    let report = fixture.report();
    assert_eq!(tree(&fixture.world), before, "演練不得改動暫存樹");
    assert!(!fixture.world.join("preserve").exists());
    assert_eq!(report["fixed_list_sha256"], fixture.digest.as_str());
    assert_eq!(report["authority"]["scan"]["active_attempts"], 0, "{}", report["authority"]);
    assert_eq!(report["authority"]["absent_roots_present"], serde_json::json!([]));
    // 程序清單來自真實 /proc，可能另有 pid 項目；只斷言清冊入口都在。
    let ids = |section: &str| -> Vec<String> {
        report[section]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(["service", "copy"].iter().all(|id| ids("writers").iter().any(|i| i == id)));
    assert_eq!(ids("disable"), ["service", "copy"]);
    assert!(report["disable"]["stop_processes"].is_array());
    let steps = report["removal"]["steps"].as_array().unwrap();
    assert!(steps.len() >= 4, "{steps:?}");
    assert!(steps.iter().all(|s| s["judgment"] == "continue" || s["action"].as_str().unwrap().starts_with("restore_mode")), "{steps:?}");
    assert_eq!(report["git"]["refs"][0]["current_oid"], fixture.oid.as_str());
    assert_eq!(report["git"]["worktrees"][0]["current_head"], fixture.oid.as_str());
    assert_eq!(report["git"]["clones"][0]["exists"], true);
    assert_eq!(report["git"]["clones"][0]["status_empty"], true);
    assert_eq!(report["git"]["mismatches"], serde_json::json!([]));
    assert_eq!(report["retire"]["container_running"], true);
    assert_eq!(report["retire"]["restart_policy"], "always");
    assert!(blocking(&report).iter().any(|b| b.contains("IntakeOpen")));
    assert!(report["retire"].get("error").is_none());
    let systemctl = fixture.log("systemctl");
    assert!(!systemctl.is_empty());
    assert!(systemctl.iter().all(|l| l.starts_with("--user show ")), "{systemctl:?}");
    let python = fixture.log("python");
    assert_eq!(python.len(), 1);
    assert!(python.iter().all(|l| l.starts_with("-I -B -c ")), "{python:?}");
    let docker = fixture.log("docker");
    assert!(!docker.is_empty());
    assert!(
        docker.iter().all(|l| l.starts_with("inspect ")
            || (l.starts_with("exec ") && l.contains("admin retire-inventory"))),
        "{docker:?}"
    );
}

#[test]
fn drift_is_reported_in_removal_and_git() {
    let fixture = Fixture::new();
    let items = fixture.home.join("items");
    // 先建立新檔再覆蓋，確保 inode 不同於原檔。
    std::fs::write(fixture.home.join("replacement"), b"sample").unwrap();
    std::fs::rename(fixture.home.join("replacement"), items.join("file")).unwrap();
    std::fs::write(items.join("extra"), b"new").unwrap();
    git(&fixture.home, &["-C", "repo", "commit", "--allow-empty", "-qm", "second"]);
    git(&fixture.home, &["-C", "repo", "update-ref", "refs/rehearse/test", "HEAD"]);
    let report = fixture.report();
    let steps = report["removal"]["steps"].as_array().unwrap();
    let stopped = |suffix: &str| {
        steps.iter().any(|s| {
            s["path"].as_str().unwrap().ends_with(suffix)
                && s["judgment"].as_str().unwrap().starts_with("stop")
        })
    };
    assert!(stopped("items/file"), "{steps:?}");
    assert!(stopped("/items"), "{steps:?}");
    let mismatches = report["git"]["mismatches"].as_array().unwrap();
    assert!(mismatches.iter().any(|m| m.as_str().unwrap().contains("refs/rehearse/test")), "{mismatches:?}");
    assert!(blocking(&report).iter().any(|b| b.starts_with("removal: ")));
    assert!(blocking(&report).iter().any(|b| b.starts_with("git: ")));
}

#[test]
fn restore_mode_steps_are_judged_like_removal_steps() {
    let fixture = Fixture::new();
    std::fs::write(fixture.home.join("prog/extra"), b"new").unwrap();
    std::fs::hard_link(fixture.home.join("items/file"), fixture.home.join("items/alias")).unwrap();
    let report = fixture.report();
    let steps = report["removal"]["steps"].as_array().unwrap();
    let judged = |prefix: &str, suffix: &str| {
        steps.iter().any(|s| {
            s["action"].as_str().unwrap().starts_with(prefix)
                && s["path"].as_str().unwrap().ends_with(suffix)
                && s["judgment"].as_str().unwrap().starts_with("stop")
        })
    };
    assert!(judged("restore_mode", "/prog"), "{steps:?}");
    assert!(judged("remove", "/prog"), "{steps:?}");
    assert!(judged("remove", "items/file"), "{steps:?}");
    assert!(blocking(&report).iter().any(|b| b.starts_with("removal: ") && b.contains("/prog")));
}

#[test]
fn retire_failure_is_isolated_to_its_section() {
    let fixture = Fixture::new();
    std::fs::write(fixture.logs.join("fail-inventory"), b"").unwrap();
    let report = fixture.report();
    assert!(report["retire"]["error"].as_str().unwrap().contains("retire-inventory"));
    assert!(report["retire"].get("blockers").is_none());
    assert!(report["git"].get("error").is_none());
    assert!(report["removal"].get("error").is_none());
    assert!(report["disable"].get("error").is_none());
    assert_eq!(report["git"]["refs"][0]["current_oid"], fixture.oid.as_str());
    assert!(blocking(&report).iter().any(|b| b.starts_with("retire: 錯誤：")));
}

#[test]
fn cli_reports_success_and_refuses_missing_config() {
    let fixture = Fixture::new();
    let status = Command::new(env!("CARGO"))
        .args(["build", "--offline", "-p", "thala-daemon", "--features", "test-support", "--bin", "thala-installer"])
        .status()
        .unwrap();
    assert!(status.success());
    let binary = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/thala-installer");
    // 假 systemctl 置於 PATH 最前，writer 探測不會呼叫真實 systemctl。
    let path = format!("{}:{GIT_PATH}", fixture.tools.display());
    let run = |config: &Path| {
        Command::new(&binary)
            .env_clear()
            .env("PATH", &path)
            .env("HOME", &fixture.home)
            .args(["rehearse", "--legacy", "cortex", "--config"])
            .arg(config)
            .output()
            .unwrap()
    };
    let before = tree(&fixture.world);
    let ok = run(&fixture.config);
    assert_eq!(ok.status.code(), Some(0), "{}", String::from_utf8_lossy(&ok.stderr));
    assert_eq!(tree(&fixture.world), before);
    let stdout = String::from_utf8(ok.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(report["fixed_list_sha256"], fixture.digest.as_str());
    assert!(report["blocking"].is_array());
    let missing = run(&fixture.world.join("missing.json"));
    assert_eq!(missing.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&missing.stderr).starts_with("REFUSED"));
    assert!(missing.stdout.is_empty());
}

#[test]
fn writers_agree_on_missing_items_and_marker_process() {
    use super::cortex_disable_exec::{HostCopyRecord, HostProcessRecord, HostUnitRecord};
    struct SyntheticHost(String);
    impl HostOpsPort for SyntheticHost {
        fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
            Ok(HostUnitRecord { facts: super::cortex_disable::UnitFacts {
                unit_file_state: "not-found".into(), active_state: "inactive".into(), wants_exists: None,
            }, main_pid: 0 })
        }
        fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
            Ok(vec![HostProcessRecord { pid: 123, uid: 1, command_line: self.0.clone(), started_ticks: 1, started_unix: 1 }])
        }
        fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> { Err("不存在的副本不應讀取".into()) }
        fn stop_disable(&mut self, _: &str) -> Result<(), String> { unreachable!() }
        fn enable(&mut self, _: &str) -> Result<(), String> { unreachable!() }
        fn start(&mut self, _: &str) -> Result<(), String> { unreachable!() }
        fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> { unreachable!() }
        fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> { Ok(false) }
        fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> { Ok(vec![]) }
        fn set_copy_mode(&mut self, _: &str, _: u64, _: u64, _: u32) -> Result<u32, String> { unreachable!() }
    }
    let fixture = Fixture::new();
    std::fs::remove_dir_all(fixture.home.join("prog")).unwrap();
    let (config, digest) = super::host::read_cortex_config(&fixture.config).unwrap();
    let mut host = SyntheticHost(config.adapter.disable_inventory.cortex_command_marker.clone());
    let expected = super::cortex::writers_can_restart(&config.adapter.disable_inventory, &config.adapter.home, &mut host).unwrap();
    assert_eq!(expected, [("service".into(), false), ("copy".into(), false), ("pid:123".into(), true)]);
    let mut retire = super::retire_ports::DockerRetireHostPort { config: config.retire.clone(), environment: BTreeMap::new(), inventory_cache: None, bundle_cache: None };
    let report = super::cortex_rehearse::rehearse(&config, &digest, &mut host, &QuietWriter, &super::cortex_git_exec::CommandGitPort, &super::cortex_removal_exec::GitTrackedFilesPort, &mut retire);
    let actual: Vec<_> = report["writers"]["entries"].as_array().unwrap().iter().map(|e| (e["id"].as_str().unwrap().to_owned(), e["can_restart"].as_bool().unwrap())).collect();
    assert_eq!(actual, expected);
}

#[test]
fn rewritten_file_is_reported_without_removal_blocker() {
    let fixture = Fixture::new();
    let (mut config, digest) = super::host::read_cortex_config(&fixture.config).unwrap();
    let entry = config.adapter.inventory.entries.iter_mut().find(|e| e.path == "~/items/file").unwrap();
    entry.rewritten_until_stop = true;
    let executable = super::cortex_inventory::validate_entry(entry).unwrap();
    let home = config.adapter.home.to_str().unwrap();
    let id = super::cortex_removal::plan_removal(&[executable], home, &[]).unwrap()[0].id.clone();
    use std::os::unix::fs::MetadataExt;
    let path = fixture.home.join("items/file");
    let metadata = std::fs::metadata(&path).unwrap();
    config.adapter.identities.insert(id, super::cortex_removal::RemovalIdentityRecord { device: metadata.dev(), inode: metadata.ino() });
    let replacement = fixture.home.join("replacement");
    std::fs::write(&replacement, b"updated").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    let mut host = SystemHostOpsPort::new(config.systemctl.clone(), config.adapter.home.clone(), config.copy_roots.clone());
    let mut retire = super::retire_ports::DockerRetireHostPort { config: config.retire.clone(), environment: BTreeMap::new(), inventory_cache: None, bundle_cache: None };
    let report = super::cortex_rehearse::rehearse(&config, &digest, &mut host, &QuietWriter, &super::cortex_git_exec::CommandGitPort, &super::cortex_removal_exec::GitTrackedFilesPort, &mut retire);
    let step = report["removal"]["steps"].as_array().unwrap().iter().find(|s| s["path"].as_str().unwrap().ends_with("items/file")).unwrap();
    assert_eq!(step["judgment"], "rewritten_until_stop：writer 停止後接受");
    assert!(!blocking(&report).iter().any(|b| b.starts_with("removal: ") && b.contains("items/file")));
}

fn post_install_blockers(report: &serde_json::Value) -> Vec<String> {
    blocking(report)
        .into_iter()
        .filter(|b| b.starts_with("post_install:"))
        .collect()
}

#[test]
fn missing_post_install_is_blocking() {
    let report = Fixture::new().report();
    let found = post_install_blockers(&report);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("缺少 post_install"));
    assert!(report["post_install"].get("expected").is_none());
}

#[test]
fn invalid_post_install_is_blocking_and_valid_is_not() {
    let invalid = serde_json::json!({
        "target_branch": " ", "integration_gate_revision": 0,
        "gate_timeout_secs": 0, "agent_parallelism": 0
    });
    let report = Fixture::with_post_install(Some(invalid)).report();
    assert_eq!(post_install_blockers(&report).len(), 4, "{report}");
    let valid = serde_json::json!({
        "target_branch": "synthetic-target", "integration_gate_revision": 7,
        "gate_timeout_secs": 1234, "agent_parallelism": 2
    });
    let report = Fixture::with_post_install(Some(valid.clone())).report();
    assert!(post_install_blockers(&report).is_empty(), "{report}");
    assert_eq!(report["post_install"]["expected"], valid);
}
