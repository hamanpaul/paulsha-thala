//! 移除 journal 的中斷重跑契約。
use super::cortex_removal::RemovalActionRecord;
use super::cortex_removal_exec::{MemoryRemovalJournalRecord, RemovalJournalPort};

#[test]
fn restoration_and_removal_have_distinct_journal_entries() {
    let mut journal = MemoryRemovalJournalRecord::default();
    let restore = RemovalActionRecord::RestoreMode { mode: 0o700 };
    let remove = RemovalActionRecord::Remove;
    journal.record_intent("item", &restore).unwrap();
    journal.record_completed("item", &restore).unwrap();
    assert!(journal.completed("item", &restore).unwrap());
    assert!(!journal.completed("item", &remove).unwrap());
    assert!(!journal.intent("item", &remove).unwrap());
    assert!(journal.record_completed("item", &remove).is_err());
}
