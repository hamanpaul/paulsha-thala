//! 模型表現統計的唯讀快照。
mod common;

#[test]
fn no_started_attempts_produces_empty_models() {
    let conn = common::seeded();
    let expected: u64 = conn
        .query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    assert_eq!(summary.as_of_seq.0, expected);
    assert!(summary.models.is_empty());
    assert_eq!(summary.unattributed_candidates, 0);
}
