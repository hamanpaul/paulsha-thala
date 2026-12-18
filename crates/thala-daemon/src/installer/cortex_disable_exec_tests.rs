use super::cortex_disable_exec::*;

#[test]
fn memory_journal_preserves_original_intent_and_completion() {
    let mut journal = MemoryDisableJournalRecord::default();
    let original = DisableOriginalRecord::Copy {
        device: 1,
        inode: 2,
        mode: 0o755,
    };
    journal
        .record_intent("copy", "restrict", original.clone())
        .unwrap();
    journal
        .record_intent(
            "copy",
            "restrict",
            DisableOriginalRecord::Copy {
                device: 1,
                inode: 2,
                mode: 0,
            },
        )
        .unwrap();
    assert_eq!(
        journal.original("copy", "restrict").unwrap(),
        Some(original)
    );
    assert!(!journal.completed("copy", "restrict").unwrap());
    journal
        .record_result("copy", "restrict", "verified".into())
        .unwrap();
    assert!(journal.completed("copy", "restrict").unwrap());
}

#[test]
fn process_observation_retains_ticks_and_unix_time() {
    let process = HostProcessRecord {
        pid: 42,
        uid: 1000,
        command_line: "cortex".into(),
        started_ticks: 12345,
        started_unix: 1700000000,
    };
    assert_eq!(process.started_ticks, 12345);
    assert_eq!(process.started_unix, 1700000000);
}
