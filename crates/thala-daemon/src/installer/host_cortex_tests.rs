use super::cortex::CortexInstallConfigRecord;
use super::*;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerItemKey, InstallerItemScopeKind, InstallerReplacementRecord,
    OwnerSignoffRecord,
};
struct Target;

fn sample_config() -> CortexInstallConfigRecord {
    let value = serde_json::json!({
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
