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
        assert_eq!(j.original("same", "remove").unwrap(), Some(original));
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
        j.original("same", "remove").unwrap(),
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
        j.original("x", "y").unwrap(),
        Some(DisableOriginalRecord::None)
    );
}
