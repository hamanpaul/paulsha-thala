use super::cortex_disable_exec::*;

#[test]
fn memory_journal_preserves_original_intent_and_completion() {
    let mut journal = MemoryDisableJournal::default();
    let original = DisableOriginal::Copy {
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
            DisableOriginal::Copy {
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
