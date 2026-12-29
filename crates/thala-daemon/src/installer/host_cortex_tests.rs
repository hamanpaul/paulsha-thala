use super::cortex::CortexInstallConfigRecord;
use super::*;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerItemKey, InstallerItemScopeKind, InstallerReplacementRecord,
    OwnerSignoffRecord,
};
struct Target;

fn sample_config() -> CortexInstallConfigRecord {
    let value = serde_json::json!({
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]}, "readback_samples": 1,
        "post_install": {"target_branch": "main", "integration_gate_revision": 3, "gate_timeout_secs": 3600, "agent_parallelism": 2},
        "instance": "test", "systemctl": "/synthetic/systemctl", "copy_roots": [],
        "adapter": {
            "home": "/synthetic/owner",
            "disable_inventory": {"schema_version": 1, "entries": [], "protected_paths": [], "content_checks": [], "legacy_command_fragments": [], "migrated_since_unix": 0, "cortex_command_marker": "cortex"},
            "probes": {}, "authority_roots": [{"coordinator": "/synthetic/root", "control": "None"}],
            "absent_roots": [], "inventory": {"schema_version": 1}, "identities": {},
            "git": {"schema_version": 1, "refs": [], "worktrees": [], "clones": []},
            "restart_period_secs": 1
        }
    });
    serde_json::from_value(value).unwrap()
}

#[test]
fn cortex_config_rejects_unknown_fields() {
    let config = sample_config();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.json");
    let bytes = format!("{}\n  ", serde_json::to_string(&config).unwrap());
    fs::write(&path, &bytes).unwrap();
    let (_, digest) = host::read_cortex_config(&path).unwrap();
    use sha2::{Digest, Sha256};
    assert_eq!(digest, format!("{:x}", Sha256::digest(bytes.as_bytes())));
    let mut invalid = serde_json::to_value(config).unwrap();
    invalid["unexpected"] = true.into();
    assert!(serde_json::from_value::<CortexInstallConfigRecord>(invalid).is_err());
}
impl InstallTargetPort for Target {
    fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        Err(InstallerError::Adapter("stop".into()))
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn health(&self) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn handoff_artifact(&self) -> Result<super::HandoffArtifactRecord, InstallerError> {
        Ok(super::HandoffArtifactRecord {
            image_digest: super::host_marker_tests::IMAGE.into(),
            binary_digest: Some(super::host_marker_tests::BINARY.into()),
        })
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
}

#[test]
fn recover_preserves_replacement_items_and_signoffs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("legacy");
    fixture_init(&root).unwrap();
    let legacy = FixtureLegacy::open(&root).unwrap();
    let state = temp.path().join("state");
    fs::create_dir(&state).unwrap();
    let binding = InstallerBindingRecord {
        adapter_kind: "fixture".into(),
        fixed_list_sha256: "a".repeat(64),
        source_tree: "tree".into(),
        host_id: "host".into(),
        owner_uid: 42,
        home: "/synthetic/user".into(),
        state_dir: state.to_string_lossy().into_owned(),
        deployment_sha256: "b".repeat(64),
    };
    let signoffs = vec![
        OwnerSignoffRecord::FixedList {
            fixed_list_sha256: "a".repeat(64),
            recorded_unix: 0,
        },
        OwnerSignoffRecord::StartTime {
            start_unix: 0,
            recorded_unix: 0,
        },
    ];
    atomic_json(&state.join("signoffs.json"), &signoffs).unwrap();
    let mut replacement = InstallerReplacementRecord {
        binding: binding.clone(),
        items: vec![],
        signoffs,
        resume_removal: true,
    };
    let key = InstallerItemKey {
        scope: InstallerItemScopeKind::Disable,
        id: "one".into(),
        step: "stop".into(),
    };
    replacement.record_item_intent(key.clone(), None).unwrap();
    replacement
        .record_item_result(&key, "completed".into())
        .unwrap();
    let target = Target;
    let mut engine = Engine {
        state: state.clone(),
        formal: Some(binding),
        post_install: None,
        legacy_root: None,
        legacy_identity: None,
        legacy: &legacy,
        target: &target,
        sleep: |_| {},
        now: || Duration::ZERO,
        kill_seq: None,
        kill_point: None,
        out: Box::new(io::sink()),
    };
    let mut prior = fresh_run();
    prior.replacement = Some(replacement.clone());
    engine.save(&mut prior).unwrap();
    let run = engine.execute(true, false).unwrap();
    replacement.resume_removal = false;
    assert_eq!(
        serde_json::to_value(run.replacement.unwrap()).unwrap(),
        serde_json::to_value(replacement).unwrap()
    );
}

#[test]
fn file_journal_persists_scoped_items_across_instances() {
    use super::cortex_removal::RemovalActionRecord;
    use super::cortex_removal_exec::RemovalJournalPort;
    use super::replacement_journal::FileReplacementJournal;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.json");
    let mut run = fresh_run();
    run.replacement = Some(InstallerReplacementRecord {
        binding: InstallerBindingRecord {
            adapter_kind: "cortex".into(),
            fixed_list_sha256: "a".repeat(64),
            source_tree: "tree".into(),
            host_id: "host".into(),
            owner_uid: 42,
            home: "/synthetic/user".into(),
            state_dir: "/synthetic/state".into(),
            deployment_sha256: "b".repeat(64),
        },
        items: vec![],
        signoffs: vec![],
        resume_removal: false,
    });
    atomic_json(&path, &run).unwrap();
    let mut first = FileReplacementJournal::new(path.clone());
    first
        .record_intent("git:ref:one", &RemovalActionRecord::Remove)
        .unwrap();
    let mut second = FileReplacementJournal::new(path.clone());
    second
        .record_completed("git:ref:one", &RemovalActionRecord::Remove)
        .unwrap();
    second
        .record_intent("file:one", &RemovalActionRecord::Remove)
        .unwrap();
    let saved: InstallerRunRecord = read_json(&path).unwrap();
    let items = saved.replacement.unwrap().items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].key.scope, InstallerItemScopeKind::Git);
    assert_eq!(items[1].key.scope, InstallerItemScopeKind::Removal);
    assert!(first
        .completed("git:ref:one", &RemovalActionRecord::Remove)
        .unwrap());
}

#[test]
fn cortex_binding_uses_injected_host_identity_and_exact_state_path() {
    let temp = tempfile::tempdir().unwrap();
    let machine_id = temp.path().join("machine-id");
    fs::write(&machine_id, "  synthetic-host\n").unwrap();
    let home = temp.path().join("resident");
    let binding = host::cortex_binding(
        "a".repeat(64),
        "source-tree",
        &machine_id,
        42,
        &home,
        "instance",
        "b".repeat(64),
    )
    .unwrap();
    assert_eq!(binding.adapter_kind, "cortex");
    assert_eq!(binding.fixed_list_sha256, "a".repeat(64));
    assert_eq!(binding.source_tree, "source-tree");
    assert_eq!(binding.host_id, "synthetic-host");
    assert_eq!(binding.owner_uid, 42);
    assert_eq!(binding.home, home.to_str().unwrap());
    assert_eq!(
        binding.state_dir,
        home.join(".local/state/thala-installer/instance")
            .to_str()
            .unwrap()
    );
    assert_eq!(binding.deployment_sha256, "b".repeat(64));
    assert!(host::cortex_binding(
        "a".repeat(64),
        "tree",
        &temp.path().join("missing"),
        42,
        &home,
        "instance",
        "b".repeat(64)
    )
    .is_err());
    assert!(host::cortex_binding(
        "a".repeat(64),
        "tree",
        &machine_id,
        42,
        &home,
        "../escape",
        "b".repeat(64)
    )
    .is_err());
}

#[test]
fn formal_resume_and_abort_reject_changed_binding() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("legacy");
    fixture_init(&root).unwrap();
    let legacy = FixtureLegacy::open(&root).unwrap();
    let state = temp.path().join("state");
    fs::create_dir(&state).unwrap();
    let binding = InstallerBindingRecord {
        adapter_kind: "cortex".into(),
        fixed_list_sha256: "a".repeat(64),
        source_tree: "tree".into(),
        host_id: "host".into(),
        owner_uid: 42,
        home: "/synthetic/user".into(),
        state_dir: state.to_string_lossy().into_owned(),
        deployment_sha256: "b".repeat(64),
    };
    let mut prior = fresh_run();
    prior.replacement = Some(InstallerReplacementRecord {
        binding: binding.clone(),
        items: vec![],
        signoffs: vec![],
        resume_removal: false,
    });
    atomic_json(&state.join("journal.json"), &prior).unwrap();
    let mut variants = Vec::new();
    let mut changed = binding.clone();
    changed.adapter_kind = "fixture".into();
    variants.push(changed);
    let mut changed = binding.clone();
    changed.fixed_list_sha256 = "c".repeat(64);
    variants.push(changed);
    let mut changed = binding.clone();
    changed.source_tree = "other".into();
    variants.push(changed);
    let mut changed = binding.clone();
    changed.host_id = "other".into();
    variants.push(changed);
    let mut changed = binding.clone();
    changed.owner_uid += 1;
    variants.push(changed);
    let mut changed = binding.clone();
    changed.home = "/synthetic/other".into();
    variants.push(changed);
    let mut changed = binding.clone();
    changed.state_dir = temp.path().join("other").to_string_lossy().into_owned();
    variants.push(changed);
    let mut changed = binding;
    changed.deployment_sha256 = "d".repeat(64);
    variants.push(changed);
    for binding in variants {
        let target = Target;
        let mut engine = Engine {
            state: state.clone(),
            formal: Some(binding),
            post_install: None,
            legacy_root: None,
            legacy_identity: None,
            legacy: &legacy,
            target: &target,
            sleep: |_| {},
            now: || Duration::ZERO,
            kill_seq: None,
            kill_point: None,
            out: Box::new(io::sink()),
        };
        assert!(engine.execute(true, false).is_err());
        assert!(engine.abort().is_err());
    }
}

#[test]
fn cortex_system_ports_can_be_constructed_without_calls() {
    let temp = tempfile::tempdir().unwrap();
    let _legacy = host::system_cortex_legacy(sample_config(), &temp.path().join("journal.json"));
}

#[test]
fn cortex_cli_requires_the_matching_source() {
    use super::host::Cli;
    use clap::Parser;
    for args in [
        vec![
            "installer",
            "run",
            "--legacy",
            "cortex",
            "--config",
            "/tmp/config",
        ],
        vec![
            "installer",
            "run",
            "--legacy",
            "fixture",
            "--legacy-root",
            "/tmp/fixture",
        ],
        vec![
            "installer",
            "resume",
            "--recover",
            "--config",
            "/tmp/config",
        ],
        vec!["installer", "abort", "--config", "/tmp/config"],
    ] {
        assert!(Cli::try_parse_from(args).is_ok());
    }
    for args in [
        vec![
            "installer",
            "run",
            "--legacy",
            "cortex",
            "--legacy-root",
            "/tmp/fixture",
        ],
        vec![
            "installer",
            "run",
            "--legacy",
            "fixture",
            "--config",
            "/tmp/config",
        ],
        vec!["installer", "resume", "--recover"],
        vec![
            "installer",
            "abort",
            "--config",
            "/tmp/config",
            "--legacy-root",
            "/tmp/fixture",
        ],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[test]
fn cortex_dispatch_rejects_non_direct_deployment() {
    let temp = tempfile::tempdir().unwrap();
    let result = host::dispatch(
        host::Command::Run {
            legacy: "cortex".into(),
            legacy_root: None,
            config: Some(temp.path().join("config.json")),
            dry_run: false,
        },
        temp.path(),
        &Default::default(),
        temp.path(),
    );
    assert!(result.unwrap_err().to_string().contains("direct"));
}

struct IdentityTarget;
impl InstallTargetPort for IdentityTarget {
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("b".repeat(64)))
    }
    fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        panic!("unexpected target call")
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        panic!("unexpected target call")
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        panic!("unexpected target call")
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        panic!("unexpected target call")
    }
    fn health(&self) -> Result<bool, InstallerError> {
        panic!("unexpected target call")
    }
    fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
        panic!("unexpected target call")
    }
    fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
        panic!("unexpected target call")
    }
    fn handoff_artifact(&self) -> Result<super::HandoffArtifactRecord, InstallerError> {
        Ok(super::HandoffArtifactRecord {
            image_digest: super::host_marker_tests::IMAGE.into(),
            binary_digest: Some(super::host_marker_tests::BINARY.into()),
        })
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        panic!("unexpected target call")
    }
}

struct NoCalls;
impl LegacyAdapterPort for NoCalls {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        panic!("unexpected port call")
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn shutdown_acknowledged(&self, _: u64) -> Result<bool, InstallerError> {
        panic!("unexpected port call")
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        panic!("unexpected port call")
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        panic!("unexpected port call")
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        panic!("unexpected port call")
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn restart_period_secs(&self) -> u64 {
        panic!("unexpected port call")
    }
}

#[test]
fn cortex_dispatch_rejects_wrong_state_and_missing_signoffs_before_port_calls() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = sample_config();
    config.adapter.home = temp.path().join("resident");
    let state = config
        .adapter
        .home
        .join(".local/state/thala-installer/test");
    fs::create_dir_all(&state).unwrap();
    let wrong_state = temp.path().join("wrong");
    fs::create_dir(&wrong_state).unwrap();
    let path = temp.path().join("config.json");
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let machine = temp.path().join("machine-id");
    fs::write(&machine, "test-host\n").unwrap();
    let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
        .into_iter()
        .collect();
    let factory = |_, _: &Path| -> Box<dyn LegacyAdapterPort> { Box::new(NoCalls) };
    for candidate in [&wrong_state, &state] {
        let result = host::dispatch_cortex(
            candidate,
            &env,
            temp.path(),
            &path,
            false,
            false,
            false,
            Some(&IdentityTarget),
            &machine,
            42,
            &factory,
        );
        assert!(result.is_err());
    }
}

// 此測試透過假 port 製造停用後的故障，不接觸真實主機程序或服務。
#[test]
#[cfg(unix)]
fn cortex_recover_retains_disable_journal_from_injected_ports() {
    let _windows = super::tests::RestartWindows::expect(1);
    use super::cortex::CortexLegacy;
    use super::cortex_disable_exec::{
        HostCopyRecord, HostOpsPort, HostProcessRecord, HostUnitRecord,
    };
    use super::cortex_effects::ControlRef;
    use super::cortex_git_exec::GitPort;
    use super::cortex_removal_exec::TrackedFilesPort;
    use super::cortex_writers::{CortexAuthorityRef, WriterProbePort};
    use super::replacement_journal::FileReplacementJournal;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    struct Host {
        mode: Rc<Cell<u32>>,
        changes: Rc<Cell<usize>>,
    }
    impl HostOpsPort for Host {
        fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
            panic!("unexpected unit")
        }
        fn stop_disable(&mut self, _: &str) -> Result<(), String> {
            panic!("unexpected unit")
        }
        fn enable(&mut self, _: &str) -> Result<(), String> {
            panic!("unexpected unit")
        }
        fn start(&mut self, _: &str) -> Result<(), String> {
            panic!("unexpected unit")
        }
        fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
            Ok(vec![])
        }
        fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> {
            panic!("unexpected process")
        }
        fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> {
            Ok(self.mode.get() != 0)
        }
        fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> {
            Ok(HostCopyRecord {
                device: 1,
                inode: 2,
                mode: self.mode.get(),
            })
        }
        fn set_copy_mode(&mut self, _: &str, _: u64, _: u64, mode: u32) -> Result<u32, String> {
            self.changes.set(self.changes.get() + 1);
            Ok(self.mode.replace(mode))
        }
    }
    struct Writer {
        calls: Rc<Cell<usize>>,
    }
    impl WriterProbePort for Writer {
        fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
            Ok(None)
        }
        fn proc_locks(&self) -> Result<String, String> {
            Ok(String::new())
        }
        fn list_pids(&self) -> Result<Vec<u32>, String> {
            let n = self.calls.get() + 1;
            self.calls.set(n);
            if n == 2 {
                Err("synthetic fault".into())
            } else {
                Ok(vec![])
            }
        }
        fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
            panic!("unexpected process")
        }
        fn list_units(&self, _: bool) -> Result<String, String> {
            Ok(String::new())
        }
    }
    struct Git;
    impl GitPort for Git {
        fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
            panic!("unexpected git")
        }
        fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
            panic!("unexpected git")
        }
        fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
            panic!("unexpected git")
        }
        fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
            panic!("unexpected git")
        }
        fn status_empty(&self, _: &Path) -> Result<bool, String> {
            panic!("unexpected git")
        }
        fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
            panic!("unexpected git")
        }
        fn stash_count(&self, _: &Path) -> Result<usize, String> {
            panic!("unexpected git")
        }
        fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
            panic!("unexpected git")
        }
        fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
            panic!("unexpected git")
        }
    }
    struct Tracked;
    impl TrackedFilesPort for Tracked {
        fn tracked_files(&self, _: &Path, _: &Path) -> Result<u64, String> {
            panic!("unexpected tracked files")
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let coordinator = temp.path().join("coordinator");
    fs::create_dir(&coordinator).unwrap();
    fs::write(
        coordinator.join("jobs.json"),
        r#"{"schema_version":2,"jobs":[],"slices":[],"workflows":[],"legacy_records":{}}"#,
    )
    .unwrap();
    let mut config = sample_config();
    config.adapter.home = temp.path().join("resident");
    config.adapter.authority_roots = vec![CortexAuthorityRef {
        coordinator,
        control: ControlRef::None,
        owner_rulings: Vec::new(),
    }];
    config.adapter.disable_inventory.entries = serde_json::from_value(serde_json::json!([{
        "id":"copy", "entrypoint":{"block_method":"mode","applicable_identities":"user","verify_method":"import"},
        "kind":{"kind":"program_copy","path":"~/copy","directory":true}
    }])).unwrap();
    config.adapter.probes.insert(
        "~/copy".into(),
        ("~/venv/bin/python".into(), "cortex".into()),
    );
    let state = config
        .adapter
        .home
        .join(".local/state/thala-installer/test");
    fs::create_dir_all(&state).unwrap();
    let config_path = temp.path().join("config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let (_, digest) = host::read_cortex_config(&config_path).unwrap();
    let signoffs = vec![
        OwnerSignoffRecord::FixedList {
            fixed_list_sha256: digest,
            recorded_unix: 0,
        },
        OwnerSignoffRecord::StartTime {
            start_unix: 0,
            recorded_unix: 0,
        },
    ];
    atomic_json(&state.join("signoffs.json"), &signoffs).unwrap();
    let machine = temp.path().join("machine-id");
    fs::write(&machine, "test-host\n").unwrap();
    let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
        .into_iter()
        .collect();
    let mode = Rc::new(Cell::new(0o755));
    let changes = Rc::new(Cell::new(0));
    let calls = Rc::new(Cell::new(0));
    let factory =
        |config: CortexInstallConfigRecord, journal: &Path| -> Box<dyn LegacyAdapterPort> {
            Box::new(CortexLegacy {
                config: config.adapter,
                host: RefCell::new(Host {
                    mode: mode.clone(),
                    changes: changes.clone(),
                }),
                writer: Writer {
                    calls: calls.clone(),
                },
                journal: RefCell::new(FileReplacementJournal::new(journal.into())),
                git: Git,
                tracked: Tracked,
                removal_journal: RefCell::new(FileReplacementJournal::new(journal.into())),
            })
        };
    super::host_marker_tests::write_evidence(&state);
    let dispatch = |recover| {
        host::dispatch_cortex(
            &state,
            &env,
            temp.path(),
            &config_path,
            recover,
            false,
            false,
            Some(&IdentityTarget),
            &machine,
            42,
            &factory,
        )
    };
    assert_eq!(dispatch(false).unwrap(), 3);
    let before: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    let prior = before.replacement.unwrap();
    assert!(!prior.items.is_empty());
    assert_eq!(changes.get(), 1);
    assert_eq!(dispatch(true).unwrap(), 3);
    let after: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    let replacement = after.replacement.unwrap();
    assert_eq!(
        serde_json::to_value(&replacement.items).unwrap(),
        serde_json::to_value(&prior.items).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&replacement.signoffs).unwrap(),
        serde_json::to_value(&signoffs).unwrap()
    );
    assert!(!replacement.resume_removal);
    assert_eq!(changes.get(), 1);
}

// 此測試透過假 port 製造停用後的故障，不接觸真實主機程序或服務。
#[test]
#[cfg(unix)]
fn cortex_injected_ports_complete_formal_replacement() {
    let _windows = super::tests::RestartWindows::expect(1);
    use super::cortex::CortexLegacy;
    use super::cortex_disable_exec::{
        HostCopyRecord, HostOpsPort, HostProcessRecord, HostUnitRecord,
    };
    use super::cortex_effects::ControlRef;
    use super::cortex_git_exec::GitPort;
    use super::cortex_removal_exec::TrackedFilesPort;
    use super::cortex_writers::{CortexAuthorityRef, WriterProbePort};
    use super::replacement_journal::FileReplacementJournal;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    struct Host {
        mode: Rc<Cell<u32>>,
        changes: Rc<Cell<usize>>,
        events: Rc<RefCell<Vec<&'static str>>>,
    }
    impl HostOpsPort for Host {
        fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
            panic!("unexpected unit")
        }
        fn stop_disable(&mut self, _: &str) -> Result<(), String> {
            panic!("unexpected unit")
        }
        fn enable(&mut self, _: &str) -> Result<(), String> {
            panic!("unexpected unit")
        }
        fn start(&mut self, _: &str) -> Result<(), String> {
            panic!("unexpected unit")
        }
        fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
            Ok(vec![])
        }
        fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> {
            panic!("unexpected process")
        }
        fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> {
            Ok(self.mode.get() != 0)
        }
        fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> {
            Ok(HostCopyRecord {
                device: 1,
                inode: 2,
                mode: self.mode.get(),
            })
        }
        fn set_copy_mode(&mut self, _: &str, _: u64, _: u64, mode: u32) -> Result<u32, String> {
            self.events.borrow_mut().push("disable");
            self.changes.set(self.changes.get() + 1);
            Ok(self.mode.replace(mode))
        }
    }
    struct Writer {
        calls: Rc<Cell<usize>>,
        events: Rc<RefCell<Vec<&'static str>>>,
    }
    impl WriterProbePort for Writer {
        fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
            Ok(None)
        }
        fn proc_locks(&self) -> Result<String, String> {
            Ok(String::new())
        }
        fn list_pids(&self) -> Result<Vec<u32>, String> {
            self.events.borrow_mut().push("scan");
            let n = self.calls.get() + 1;
            self.calls.set(n);
            if n == usize::MAX {
                Err("synthetic fault".into())
            } else {
                Ok(vec![])
            }
        }
        fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
            panic!("unexpected process")
        }
        fn list_units(&self, _: bool) -> Result<String, String> {
            Ok(String::new())
        }
    }
    struct Git {
        exists: Rc<Cell<bool>>,
        events: Rc<RefCell<Vec<&'static str>>>,
        copy: PathBuf,
    }
    impl GitPort for Git {
        fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
            if !self.exists.get() {
                assert!(!self.copy.exists());
                self.events.borrow_mut().push("verify");
            }
            Ok(self.exists.get().then(|| "a".repeat(40)))
        }
        fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
            self.events.borrow_mut().push("git");
            self.exists.set(false);
            Ok(())
        }
        fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
            Ok(vec![])
        }
        fn status_empty(&self, _: &Path) -> Result<bool, String> {
            Ok(true)
        }
        fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn stash_count(&self, _: &Path) -> Result<usize, String> {
            Ok(0)
        }
        fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
            Ok(0)
        }
        fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
            Ok(0)
        }
    }
    struct Tracked;
    impl TrackedFilesPort for Tracked {
        fn tracked_files(&self, _: &Path, _: &Path) -> Result<u64, String> {
            Ok(0)
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let coordinator = temp.path().join("coordinator");
    fs::create_dir(&coordinator).unwrap();
    fs::write(
        coordinator.join("jobs.json"),
        r#"{"schema_version":2,"jobs":[],"slices":[],"workflows":[],"legacy_records":{}}"#,
    )
    .unwrap();
    let mut config = sample_config();
    config.adapter.home = temp.path().join("resident");
    config.adapter.authority_roots = vec![CortexAuthorityRef {
        coordinator,
        control: ControlRef::None,
        owner_rulings: Vec::new(),
    }];
    config.adapter.disable_inventory.entries = serde_json::from_value(serde_json::json!([{
        "id":"copy", "entrypoint":{"block_method":"mode","applicable_identities":"user","verify_method":"import"},
        "kind":{"kind":"program_copy","path":"~/copy","directory":false}
    }])).unwrap();
    config.adapter.probes.insert(
        "~/copy".into(),
        ("~/venv/bin/python".into(), "cortex".into()),
    );
    use super::cortex_git::GitRefRecord;
    use super::cortex_inventory::{
        build_executable, EntryKind, InventoryEntryRecord, UserDispositionRecord,
    };
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use std::os::unix::fs::MetadataExt;
    fs::create_dir_all(&config.adapter.home).unwrap();
    let copy = config.adapter.home.join("copy");
    fs::write(&copy, b"synthetic").unwrap();
    let entry = |path: &str, kind, git_item: Option<&str>| InventoryEntryRecord {
        path: path.into(),
        kind,
        ownership_evidence: "evidence".into(),
        users: vec![UserDispositionRecord {
            user: "test".into(),
            evidence: "disabled".into(),
        }],
        expected_identity: "fixed".into(),
        git_item: git_item.map(str::to_owned),
        delete_preconditions: "stopped".into(),
        removal_step: "10".into(),
        absence_check: "stat".into(),
        symlink: None,
        children: vec![],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
        rewritten_until_stop: false,
    };
    config.adapter.inventory.entries = vec![
        entry("~/copy", EntryKind::File, None),
        entry("refs/heads/old", EntryKind::GitRef, Some("ref")),
    ];
    config.adapter.git.refs.push(GitRefRecord {
        id: "ref".into(),
        common_dir: temp.path().join("repo").to_string_lossy().into_owned(),
        repo_slug: "test".into(),
        ref_name: "refs/heads/old".into(),
        oid: "a".repeat(40),
        evidence: "test".into(),
    });
    let inventory = build_executable(&config.adapter.inventory).unwrap();
    let entries: Vec<_> = inventory
        .entries
        .into_iter()
        .filter(|e| e.entry().git_item.is_none())
        .collect();
    let steps = plan_removal(
        &entries,
        config.adapter.home.to_str().unwrap(),
        &["~/copy".into()],
    )
    .unwrap();
    let metadata = fs::metadata(&copy).unwrap();
    config.adapter.identities.insert(
        steps[0].id.clone(),
        RemovalIdentityRecord {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
    );
    let state = config
        .adapter
        .home
        .join(".local/state/thala-installer/test");
    fs::create_dir_all(&state).unwrap();
    let config_path = temp.path().join("config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let (_, digest) = host::read_cortex_config(&config_path).unwrap();
    let signoffs = vec![
        OwnerSignoffRecord::FixedList {
            fixed_list_sha256: digest,
            recorded_unix: 0,
        },
        OwnerSignoffRecord::StartTime {
            start_unix: 0,
            recorded_unix: 0,
        },
    ];
    atomic_json(&state.join("signoffs.json"), &signoffs).unwrap();
    let machine = temp.path().join("machine-id");
    fs::write(&machine, "test-host\n").unwrap();
    let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
        .into_iter()
        .collect();
    let mode = Rc::new(Cell::new(0o755));
    let changes = Rc::new(Cell::new(0));
    let calls = Rc::new(Cell::new(0));
    let exists = Rc::new(Cell::new(true));
    let events = Rc::new(RefCell::new(Vec::new()));
    let factory =
        |config: CortexInstallConfigRecord, journal: &Path| -> Box<dyn LegacyAdapterPort> {
            Box::new(CortexLegacy {
                config: config.adapter,
                host: RefCell::new(Host {
                    mode: mode.clone(),
                    changes: changes.clone(),
                    events: events.clone(),
                }),
                writer: Writer {
                    calls: calls.clone(),
                    events: events.clone(),
                },
                journal: RefCell::new(FileReplacementJournal::new(journal.into())),
                git: Git {
                    exists: exists.clone(),
                    events: events.clone(),
                    copy: copy.clone(),
                },
                tracked: Tracked,
                removal_journal: RefCell::new(FileReplacementJournal::new(journal.into())),
            })
        };
    super::host_marker_tests::write_evidence(&state);
    let dispatch = |recover| {
        host::dispatch_cortex(
            &state,
            &env,
            temp.path(),
            &config_path,
            recover,
            false,
            false,
            Some(&SuccessfulTarget),
            &machine,
            42,
            &factory,
        )
    };
    assert_eq!(dispatch(false).unwrap(), 0);
    let after: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    let replacement = after.replacement.unwrap();
    assert!(!copy.exists());
    assert!(!exists.get());
    let events = events.borrow();
    let index = |name| events.iter().position(|event| *event == name).unwrap();
    let disable = index("disable");
    let git = index("git");
    assert!(events[disable + 1..git].contains(&"scan"));
    assert!(index("git") < index("verify"));
    let scopes: Vec<_> = replacement
        .items
        .iter()
        .map(|item| item.key.scope)
        .collect();
    assert!(scopes.contains(&InstallerItemScopeKind::Disable));
    assert!(scopes.contains(&InstallerItemScopeKind::Git));
    assert!(scopes.contains(&InstallerItemScopeKind::Removal));
    let index = |scope| scopes.iter().position(|item| *item == scope).unwrap();
    assert!(index(InstallerItemScopeKind::Disable) < index(InstallerItemScopeKind::Git));
    assert!(index(InstallerItemScopeKind::Git) < index(InstallerItemScopeKind::Removal));
    assert!(replacement
        .items
        .iter()
        .all(|item| item.observation.is_some()));
}

#[cfg(unix)]
struct SuccessfulTarget;
#[cfg(unix)]
impl InstallTargetPort for SuccessfulTarget {
    fn db_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("test-db".into()))
    }
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("b".repeat(64)))
    }
    fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        Ok(VolumeSetKey("test".into()))
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn health(&self) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
        Ok(())
    }
    fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn handoff_artifact(&self) -> Result<super::HandoffArtifactRecord, InstallerError> {
        Ok(super::HandoffArtifactRecord {
            image_digest: super::host_marker_tests::IMAGE.into(),
            binary_digest: Some(super::host_marker_tests::BINARY.into()),
        })
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn post_install_facts(
        &self,
        _: &str,
    ) -> Result<crate::cli_m4::post_install_facts::PostInstallFactsRecord, InstallerError> {
        Ok(super::host_post_install_tests::matching_facts(
            &super::host_post_install_tests::sample_expected(),
        ))
    }
    fn runtime_instance_id(&self) -> Result<String, InstallerError> {
        Ok(super::host_post_install_tests::shared_instance_id())
    }
    fn restart(&self) -> Result<(), InstallerError> {
        super::host_post_install_tests::shared_restart();
        Ok(())
    }
}
