use super::cortex::CortexInstallConfigRecord;
use super::*;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerItemKey, InstallerItemScopeKind, InstallerReplacementRecord,
    OwnerSignoffRecord,
};
struct Target;

#[test]
fn cortex_config_rejects_unknown_fields() {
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
    let config: CortexInstallConfigRecord = serde_json::from_value(value.clone()).unwrap();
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
        resume_removal: false,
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
        legacy_root: root.clone(),
        legacy_identity: legacy.identity(&root).unwrap(),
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
    assert_eq!(
        serde_json::to_value(run.replacement.unwrap()).unwrap(),
        serde_json::to_value(replacement).unwrap()
    );
}
