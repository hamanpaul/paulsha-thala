use super::*;
use clap::Parser;

#[test]
fn signoff_requires_exactly_one_valid_argument() {
    assert!(host::Cli::try_parse_from(["installer", "signoff"]).is_err());
    assert!(
        host::Cli::try_parse_from(["installer", "signoff", "--fixed-list-sha256", "INVALID"])
            .is_err()
    );
    assert!(host::Cli::try_parse_from(["installer", "signoff", "--start-unix", "0"]).is_ok());
}

use std::collections::BTreeMap;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerItemKey, InstallerItemScopeKind, InstallerReplacementRecord,
    OwnerSignoffRecord,
};

struct Target;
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
fn binding(state: &Path) -> InstallerBindingRecord {
    InstallerBindingRecord {
        adapter_kind: "fixture".into(),
        fixed_list_sha256: "a".repeat(64),
        source_tree: "tree".into(),
        host_id: "host".into(),
        owner_uid: 42,
        home: "/synthetic/user".into(),
        state_dir: state.to_string_lossy().into_owned(),
        deployment_sha256: "b".repeat(64),
    }
}
fn engine<'a>(
    state: &Path,
    root: &Path,
    legacy: &'a FixtureLegacy,
    target: &'a Target,
) -> Engine<'a> {
    Engine {
        state: state.into(),
        formal: Some(binding(state)),
        legacy_root: root.into(),
        legacy_identity: legacy.identity(root).unwrap(),
        legacy,
        target,
        sleep: |_| {},
        now: || Duration::ZERO,
        kill_seq: None,
        kill_point: None,
        out: Box::new(io::sink()),
    }
}
fn signed(state: &Path) {
    atomic_json(
        &state.join("signoffs.json"),
        &vec![
            OwnerSignoffRecord::FixedList {
                fixed_list_sha256: "a".repeat(64),
                recorded_unix: 0,
            },
            OwnerSignoffRecord::StartTime {
                start_unix: 0,
                recorded_unix: 0,
            },
        ],
    )
    .unwrap();
}
#[test]
fn formal_refusals_and_journal_items() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("legacy");
    fixture_init(&root).unwrap();
    let legacy = FixtureLegacy::open(&root).unwrap();
    let target = Target;
    let state = temp.path().join("state");
    fs::create_dir(&state).unwrap();
    let mut e = engine(&state, &root, &legacy, &target);
    assert!(e.execute(false, false).is_err());
    assert!(!state.join("journal.json").exists());
    signed(&state);
    let mut run = fresh_run();
    run.replacement = Some(InstallerReplacementRecord {
        binding: binding(&state),
        items: vec![],
        signoffs: read_json(&state.join("signoffs.json")).unwrap(),
        resume_removal: false,
    });
    e.save(&mut run).unwrap();
    let mut disk = run.clone();
    disk.replacement
        .as_mut()
        .unwrap()
        .record_item_intent(
            InstallerItemKey {
                scope: InstallerItemScopeKind::Disable,
                id: "one".into(),
                step: "stop".into(),
            },
            None,
        )
        .unwrap();
    atomic_json(&state.join("journal.json"), &disk).unwrap();
    e.save(&mut run).unwrap();
    assert_eq!(run.replacement.as_ref().unwrap().items.len(), 1);
    let mut other = fresh_run();
    other.replacement = Some(InstallerReplacementRecord {
        binding: binding(&state),
        items: vec![],
        signoffs: vec![],
        resume_removal: false,
    });
    e.save(&mut other).unwrap();
    assert!(read_json::<InstallerRunRecord>(&state.join("journal.json"))
        .unwrap()
        .replacement
        .unwrap()
        .items
        .is_empty());
    e.formal.as_mut().unwrap().host_id = "different".into();
    assert!(e
        .execute(true, false)
        .unwrap_err()
        .to_string()
        .contains("綁定不符"));
    assert!(e.abort().unwrap_err().to_string().contains("綁定不符"));
    let wrong = temp.path().join("wrong");
    e.state = wrong.clone();
    assert!(e.execute(false, false).is_err());
    assert!(!wrong.exists());
}
#[test]
fn signoff_writes_once_per_kind() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let call = |command| dispatch(command, state, &BTreeMap::new(), state);
    assert_eq!(
        call(Command::Signoff {
            fixed_list_sha256: Some("a".repeat(64)),
            start_unix: None
        })
        .unwrap(),
        0
    );
    assert!(call(Command::Signoff {
        fixed_list_sha256: Some("a".repeat(64)),
        start_unix: None
    })
    .is_err());
    assert_eq!(
        call(Command::Signoff {
            fixed_list_sha256: None,
            start_unix: Some(0)
        })
        .unwrap(),
        0
    );
    assert!(call(Command::Signoff {
        fixed_list_sha256: None,
        start_unix: Some(0)
    })
    .is_err());
    assert_eq!(
        read_json::<Vec<OwnerSignoffRecord>>(&state.join("signoffs.json"))
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn formal_signoff_judgment_precedes_legacy_operations() {
    let cases = [
        vec![],
        vec![OwnerSignoffRecord::FixedList {
            fixed_list_sha256: "a".repeat(64),
            recorded_unix: 0,
        }],
        vec![OwnerSignoffRecord::StartTime {
            start_unix: 0,
            recorded_unix: 0,
        }],
        vec![
            OwnerSignoffRecord::FixedList {
                fixed_list_sha256: "b".repeat(64),
                recorded_unix: 0,
            },
            OwnerSignoffRecord::StartTime {
                start_unix: 0,
                recorded_unix: 0,
            },
        ],
        vec![
            OwnerSignoffRecord::FixedList {
                fixed_list_sha256: "a".repeat(64),
                recorded_unix: 0,
            },
            OwnerSignoffRecord::StartTime {
                start_unix: i64::MAX,
                recorded_unix: 0,
            },
        ],
    ];
    for signoffs in cases {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("legacy");
        fixture_init(&root).unwrap();
        let legacy = FixtureLegacy::open(&root).unwrap();
        let target = Target;
        let state = temp.path().join("state");
        fs::create_dir(&state).unwrap();
        atomic_json(&state.join("signoffs.json"), &signoffs).unwrap();
        let before = fs::read(root.join("state/authority.json")).unwrap();
        let mut e = engine(&state, &root, &legacy, &target);
        assert!(e.execute(false, false).is_err());
        assert!(!state.join("journal.json").exists());
        assert_eq!(fs::read(root.join("state/authority.json")).unwrap(), before);
        assert!(!root.join("fence").exists());
    }
}
#[test]
fn formal_run_records_binding_and_signoffs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("legacy");
    fixture_init(&root).unwrap();
    let legacy = FixtureLegacy::open(&root).unwrap();
    let target = Target;
    let state = temp.path().join("state");
    fs::create_dir(&state).unwrap();
    signed(&state);
    let mut e = engine(&state, &root, &legacy, &target);
    let run = e.execute(false, false).unwrap();
    let replacement = run.replacement.unwrap();
    assert_eq!(replacement.binding, binding(&state));
    assert_eq!(replacement.signoffs.len(), 2);
    assert!(replacement.items.is_empty());
    assert_ne!(run.step, InstallerStepKind::AcquireLock);
}
