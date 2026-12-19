use super::cortex_disable_exec::{DisableJournalPort, DisableOriginalRecord};
use super::cortex_removal::RemovalActionRecord;
use super::cortex_removal_exec::RemovalJournalPort;
use super::replacement_journal::ReplacementJournal;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerItemScopeKind, InstallerReplacementRecord,
};

fn fixture_run() -> thala_domain::replacement_fence::InstallerRunRecord {
    let mut run = super::host::fresh_run();
    run.replacement = Some(InstallerReplacementRecord {
        binding: InstallerBindingRecord {
            adapter_kind: String::new(),
            fixed_list_sha256: String::new(),
            source_tree: String::new(),
            host_id: String::new(),
            owner_uid: 0,
            home: String::new(),
            state_dir: String::new(),
            deployment_sha256: String::new(),
        },
        items: vec![],
        signoffs: vec![],
        resume_removal: false,
    });
    run
}

#[test]
fn journal_roundtrip_and_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.json");
    let mut run = fixture_run();
    let mut count = 0;
    let mut save = |run: &_| {
        count += 1;
        std::fs::write(&path, serde_json::to_vec(run).unwrap()).map_err(|e| e.to_string())
    };
    {
        let mut j =
            ReplacementJournal::new(&mut run, InstallerItemScopeKind::Disable, &mut save).unwrap();
        let original = DisableOriginalRecord::Unit {
            enabled: true,
            active: false,
        };
        DisableJournalPort::record_intent(&mut j, "same", "remove", original.clone()).unwrap();
        DisableJournalPort::record_intent(&mut j, "same", "remove", DisableOriginalRecord::None)
            .unwrap();
        assert_eq!(DisableJournalPort::original(&j, "same", "remove").unwrap(), Some(original));
        assert!(j.record_result("missing", "x", "x".into()).is_err());
        j.record_result("same", "remove", "done".into()).unwrap();
        assert!(DisableJournalPort::completed(&j, "same", "remove").unwrap());
        assert!(j.record_result("same", "remove", "changed".into()).is_err());
    }
    {
        let mut j =
            ReplacementJournal::new(&mut run, InstallerItemScopeKind::Removal, &mut save).unwrap();
        let restore = RemovalActionRecord::RestoreMode { mode: 0o700 };
        let remove = RemovalActionRecord::Remove;
        assert!(!j.intent("same", &remove).unwrap());
        assert!(j.record_completed("same", &remove).is_err());
        RemovalJournalPort::record_intent(&mut j, "same", &restore).unwrap();
        j.record_completed("same", &restore).unwrap();
        assert!(!RemovalJournalPort::completed(&j, "same", &remove).unwrap());
    }
    {
        let mut j =
            ReplacementJournal::new(&mut run, InstallerItemScopeKind::Git, &mut save).unwrap();
        assert!(!DisableJournalPort::completed(&j, "same", "remove").unwrap());
        DisableJournalPort::record_intent(&mut j, "same", "remove", DisableOriginalRecord::None)
            .unwrap();
    }
    assert_eq!(count, 6);
    let mut loaded = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut noop = |_: &_| Ok(());
    let j =
        ReplacementJournal::new(&mut loaded, InstallerItemScopeKind::Disable, &mut noop).unwrap();
    assert!(DisableJournalPort::completed(&j, "same", "remove").unwrap());
    assert_eq!(
        DisableJournalPort::original(&j, "same", "remove").unwrap(),
        Some(DisableOriginalRecord::Unit {
            enabled: true,
            active: false
        })
    );
}

#[test]
fn rejects_missing_replacement_and_propagates_save_error() {
    let mut run = super::host::fresh_run();
    let mut fail = |_: &_| Err("save failed".to_string());
    assert!(ReplacementJournal::new(&mut run, InstallerItemScopeKind::Disable, &mut fail).is_err());
    let mut run = fixture_run();
    let mut j =
        ReplacementJournal::new(&mut run, InstallerItemScopeKind::Disable, &mut fail).unwrap();
    assert_eq!(
        DisableJournalPort::record_intent(&mut j, "x", "y", DisableOriginalRecord::None),
        Err("save failed".into())
    );
    assert_eq!(
        DisableJournalPort::original(&j, "x", "y").unwrap(),
        Some(DisableOriginalRecord::None)
    );
}

use super::cortex_disable_exec::*;
#[derive(Default)]
struct CopyHost {
    mode: u32,
    inode: u64,
    changes: Vec<u32>,
    hits: bool,
}
impl HostOpsPort for CopyHost {
    fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
        Err("unexpected unit".into())
    }
    fn stop_disable(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected unit".into())
    }
    fn enable(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected unit".into())
    }
    fn start(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected unit".into())
    }
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
        Ok(vec![])
    }
    fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> {
        Err("unexpected process".into())
    }
    fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> {
        Ok(self.mode != 0)
    }
    fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
        Ok(if self.hits {
            vec!["old".into()]
        } else {
            vec![]
        })
    }
    fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> {
        Ok(HostCopyRecord {
            device: 1,
            inode: self.inode,
            mode: self.mode,
        })
    }
    fn set_copy_mode(
        &mut self,
        _: &str,
        device: u64,
        inode: u64,
        mode: u32,
    ) -> Result<u32, String> {
        if (device, inode) != (1, self.inode) {
            return Err("identity".into());
        }
        let old = self.mode;
        self.mode = mode;
        self.changes.push(mode);
        Ok(old)
    }
}

#[test]
fn executors_match_memory_journals() {
    use super::cortex_disable::*;
    use super::cortex_removal::{RemovalIdentityRecord, RemovalStepRecord};
    use super::cortex_removal_exec::{
        execute_removal, GitTrackedFilesPort, MemoryRemovalJournalRecord,
    };
    use std::os::unix::fs::MetadataExt;
    let inventory = DisableInventoryRecord {
        schema_version: 1,
        entries: vec![DisableEntryRecord {
            id: "copy".into(),
            entrypoint: super::cortex_inventory::EntrypointDisableRecord {
                block_method: "mode".into(),
                applicable_identities: "user".into(),
                verify_method: "mode".into(),
            },
            kind: DisableEntryKind::ProgramCopy {
                path: "~/copy".into(),
                directory: false,
            },
        }],
        protected_paths: vec![],
        content_checks: vec![],
        legacy_command_fragments: vec![],
        migrated_since_unix: 1,
        cortex_command_marker: "cortex".into(),
    };
    let probes = [("~/copy".into(), ("python".into(), "module".into()))]
        .into_iter()
        .collect();
    let mut first = CopyHost {
        mode: 0o755,
        inode: 2,
        ..Default::default()
    };
    let mut second = CopyHost {
        mode: 0o755,
        inode: 2,
        ..Default::default()
    };
    let mut memory = MemoryDisableJournalRecord::default();
    let mut run = fixture_run();
    let mut save = |_: &_| Ok(());
    let mut journal =
        ReplacementJournal::new(&mut run, InstallerItemScopeKind::Disable, &mut save).unwrap();
    assert_eq!(
        execute_disable(&inventory, &mut first, &mut memory, &probes),
        execute_disable(&inventory, &mut second, &mut journal, &probes)
    );
    assert_eq!(first.changes, second.changes);
    assert_eq!(
        DisableJournalPort::original(&memory, "copy", "restrict"),
        DisableJournalPort::original(&journal, "copy", "restrict")
    );
    assert_eq!(
        DisableJournalPort::completed(&memory, "copy", "restrict"),
        DisableJournalPort::completed(&journal, "copy", "restrict")
    );
    let temp = tempfile::tempdir().unwrap();
    let mut memory = MemoryRemovalJournalRecord::default();
    let mut journal =
        ReplacementJournal::new(&mut run, InstallerItemScopeKind::Removal, &mut save).unwrap();
    for j in [&mut memory as &mut dyn RemovalJournalPort, &mut journal] {
        let path = temp.path().join("item");
        std::fs::write(&path, b"x").unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        let entry = serde_json::from_value(
            serde_json::json!({"path": path.to_str().unwrap(), "kind": "file"}),
        )
        .unwrap();
        let step = RemovalStepRecord {
            id: "item".into(),
            path: path.clone(),
            anchor: temp.path().into(),
            entry,
            action: RemovalActionRecord::Remove,
        };
        let identities = [(
            "item".to_owned(),
            RemovalIdentityRecord {
                device: metadata.dev(),
                inode: metadata.ino(),
            },
        )]
        .into_iter()
        .collect();
        execute_removal(
            &[step],
            &identities,
            j,
            &GitTrackedFilesPort,
            true,
            temp.path().to_str().unwrap(),
        )
        .unwrap();
        assert!(!path.exists());
        assert!(j.completed("item", &RemovalActionRecord::Remove).unwrap());
    }
}

#[test]
fn persistence_observes_each_write_and_rejections_do_not_persist() {
    use std::cell::{Cell, RefCell};
    use thala_domain::replacement_fence::{InstallerItemKey, InstallerRunRecord};

    let snapshots = RefCell::new(Vec::<InstallerRunRecord>::new());
    let fail = Cell::new(false);
    let mut save = |run: &InstallerRunRecord| {
        snapshots.borrow_mut().push(run.clone());
        if fail.get() { Err("save failed".into()) } else { Ok(()) }
    };
    let key = |scope, step: &str| InstallerItemKey { scope, id: "item".into(), step: step.into() };
    let mut run = fixture_run();
    {
        let mut j = ReplacementJournal::new(&mut run, InstallerItemScopeKind::Disable, &mut save).unwrap();
        let original = DisableOriginalRecord::Unit { enabled: true, active: false };
        DisableJournalPort::record_intent(&mut j, "item", "stop", original.clone()).unwrap();
        assert_eq!(snapshots.borrow().len(), 1);
        assert_eq!(snapshots.borrow()[0].replacement.as_ref().unwrap().item_original(&key(InstallerItemScopeKind::Disable, "stop")), Some(&serde_json::to_value(&original).unwrap()));
        assert_eq!(DisableJournalPort::original(&j, "item", "stop").unwrap(), Some(original));
        assert!(!DisableJournalPort::completed(&j, "item", "stop").unwrap());
        assert!(j.record_result("missing", "stop", "done".into()).is_err());
        assert_eq!(snapshots.borrow().len(), 1);
        j.record_result("item", "stop", "done".into()).unwrap();
        assert_eq!(snapshots.borrow().len(), 2);
        assert_eq!(snapshots.borrow()[1].replacement.as_ref().unwrap().items[0].observation.as_deref(), Some("done"));
        assert!(j.record_result("item", "stop", "different".into()).is_err());
        assert_eq!(snapshots.borrow().len(), 2);
        DisableJournalPort::record_intent(&mut j, "item", "fail", DisableOriginalRecord::None).unwrap();
        assert_eq!(snapshots.borrow().len(), 3);
        fail.set(true);
        assert_eq!(j.record_result("item", "fail", "done".into()), Err("save failed".into()));
        assert_eq!(snapshots.borrow().len(), 4);
        assert!(snapshots.borrow()[3].replacement.as_ref().unwrap().item_completed(&key(InstallerItemScopeKind::Disable, "fail")));
        assert!(DisableJournalPort::completed(&j, "item", "fail").unwrap());
        assert_eq!(snapshots.borrow().len(), 4);
    }
    {
        let mut j = ReplacementJournal::new(&mut run, InstallerItemScopeKind::Removal, &mut save).unwrap();
        let action = RemovalActionRecord::Remove;
        assert_eq!(RemovalJournalPort::record_intent(&mut j, "item", &action), Err("save failed".into()));
        assert_eq!(snapshots.borrow().len(), 5);
        assert!(snapshots.borrow()[4].replacement.as_ref().unwrap().item_intended(&key(InstallerItemScopeKind::Removal, "remove")));
        assert!(j.intent("item", &action).unwrap());
        assert_eq!(j.record_completed("item", &action), Err("save failed".into()));
        assert_eq!(snapshots.borrow().len(), 6);
        let snapshot = snapshots.borrow();
        let item = snapshot[5].replacement.as_ref().unwrap().items.iter().find(|item| item.key == key(InstallerItemScopeKind::Removal, "remove")).unwrap();
        assert_eq!(item.observation.as_deref(), Some("completed"));
        assert!(RemovalJournalPort::completed(&j, "item", &action).unwrap());
        drop(snapshot);
        assert_eq!(snapshots.borrow().len(), 6);
        fail.set(false);
        let restore = RemovalActionRecord::RestoreMode { mode: 0o700 };
        RemovalJournalPort::record_intent(&mut j, "item", &restore).unwrap();
        assert_eq!(snapshots.borrow().len(), 7);
        assert!(snapshots.borrow()[6].replacement.as_ref().unwrap().item_intended(&key(InstallerItemScopeKind::Removal, "restore_mode")));
        j.record_completed("item", &restore).unwrap();
        assert_eq!(snapshots.borrow().len(), 8);
        assert!(snapshots.borrow()[7].replacement.as_ref().unwrap().item_completed(&key(InstallerItemScopeKind::Removal, "restore_mode")));
        assert!(j.record_completed("missing", &restore).is_err());
        assert_eq!(snapshots.borrow().len(), 8);
    }
}
