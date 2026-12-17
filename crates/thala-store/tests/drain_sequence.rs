use thala_domain::release::DispatchGateReason;
use thala_store::{connection::open_path, write::set_dispatch_gate_checked_opened};

#[test]
fn opened_sequence_is_the_inserted_gate_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_path(&dir.path().join("state.db")).unwrap();
    let opened =
        set_dispatch_gate_checked_opened(&db, DispatchGateReason::Drain, "operator", "test", true)
            .unwrap()
            .unwrap();
    let stored: i64 = db
        .query_row(
            "SELECT opened_seq FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(opened, stored);
    assert_eq!(
        set_dispatch_gate_checked_opened(&db, DispatchGateReason::Drain, "operator", "test", true)
            .unwrap(),
        None
    );
}

#[test]
fn conditional_close_preserves_replacement_and_rejects_missing() {
    use thala_store::write::{close_drain_gate_checked_seq, set_dispatch_gate};
    let dir = tempfile::tempdir().unwrap();
    let db = open_path(&dir.path().join("state.db")).unwrap();
    let open = || {
        set_dispatch_gate_checked_opened(&db, DispatchGateReason::Drain, "operator", "test", true)
            .unwrap()
            .unwrap()
    };
    let first = open();
    assert!(close_drain_gate_checked_seq(&db, first + 1).is_err());
    set_dispatch_gate(&db, DispatchGateReason::Drain, "operator", "test", false).unwrap();
    let second = open();
    assert_ne!(first, second);
    assert!(close_drain_gate_checked_seq(&db, first).is_err());
    let current: i64 = db
        .query_row(
            "SELECT opened_seq FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, second);
    close_drain_gate_checked_seq(&db, second).unwrap();
    assert!(close_drain_gate_checked_seq(&db, second).is_err());
}
