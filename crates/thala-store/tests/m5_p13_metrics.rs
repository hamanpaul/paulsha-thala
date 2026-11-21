use rusqlite::Connection;
use thala_domain::digest::Digest;
use thala_store::facts::{
    judgment_provider_cost_for_freeze, judgment_provider_cost_total, load_shadow_audit,
    load_shadow_audit_for_freeze,
};

#[test]
fn current_metrics_exclude_old_freezes() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE claims(claim_id TEXT, created_seq INTEGER);
        CREATE TABLE authorization(claim_id TEXT, version INTEGER, content_json TEXT);
        CREATE TABLE jobs(claim_id TEXT);
        CREATE TABLE review_quality(claim_id TEXT);
        CREATE TABLE judgment_shadow_inputs(shadow_id TEXT, claim_id TEXT, point TEXT);
        CREATE TABLE judgment_shadow_results(shadow_id TEXT, agrees INTEGER, reply_kind TEXT, final_call_id TEXT, qualification_json TEXT);
        CREATE TABLE judgment_provider_calls(call_id TEXT, shadow_id TEXT, attempt INTEGER, cost_micros INTEGER, outcome TEXT, deferral TEXT);
        INSERT INTO claims VALUES('old',1),('current',2);
        INSERT INTO jobs VALUES('old'),('current');
        INSERT INTO judgment_shadow_inputs VALUES('old','old','agent_model_selection'),('current','current','agent_model_selection');
        INSERT INTO judgment_provider_calls VALUES('old','old',1,10,'answer',NULL),('current','current',1,20,'answer',NULL);").unwrap();
    let freeze = Digest::of(&"current");
    let old = Digest::of(&"old");
    for (claim, digest) in [("old", old), ("current", freeze)] {
        db.execute(
            "INSERT INTO authorization VALUES(?1,1,?2)",
            rusqlite::params![
                claim,
                serde_json::json!({"measurement_freeze":digest}).to_string()
            ],
        )
        .unwrap();
    }
    assert_eq!(judgment_provider_cost_total(&db).unwrap(), 30);
    assert_eq!(judgment_provider_cost_for_freeze(&db, &freeze).unwrap(), 20);
    let all = load_shadow_audit(&db).unwrap();
    let current = load_shadow_audit_for_freeze(&db, &freeze).unwrap();
    assert_eq!(all.iter().map(|row| row.pending_results).sum::<u32>(), 2);
    assert_eq!(
        current.iter().map(|row| row.pending_results).sum::<u32>(),
        1
    );
    assert_eq!(
        current
            .iter()
            .map(|row| row.provider_cost_micros)
            .sum::<u64>(),
        20
    );
}
