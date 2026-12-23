use thala_domain::ids::Seq;
use thala_store::{connection::open_in_memory, facts};

#[test]
fn empty_daily_summary_has_no_attempts_or_policy() {
    let conn = open_in_memory().unwrap();
    let seq = facts::load_current_facts_seq(&conn).unwrap();
    let view = facts::load_daily_summary(&conn, 100, 200, Seq(seq.0)).unwrap();
    assert!(view.usage.is_empty());
    assert!(view.api_spend.is_empty());
    assert!(view.policy_at_start.is_none());
}
