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
