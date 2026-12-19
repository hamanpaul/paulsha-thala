use super::retire_exec::*;

#[test]
fn journal_requires_intent_before_result() {
    let mut journal = RetireMemoryJournal::default();
    assert!(journal
        .record_result("preserve", serde_json::Value::Null)
        .is_err());
    journal.record_intent("preserve").unwrap();
    assert!(!journal.completed("preserve").unwrap());
    journal
        .record_result("preserve", serde_json::json!({"ok": true}))
        .unwrap();
    assert!(journal.completed("preserve").unwrap());
}
