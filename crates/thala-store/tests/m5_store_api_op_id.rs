//! F-AUD4（op_id 部分；WP3）：store 的 decision 寫入點把環境變數 `THALA_OP_ID` 寫進 `decision_clock.op_id`。
//!
//! 獨立測試 binary、只有一個測試：設定行程環境變數不會干擾其他測試。分類比對（`exec decide` 的 op_id
//! 對到 `final_approval` → NotCounted）由 WP5 的報表端完成（半邊：待 WP5）。

mod common;

use thala_domain::ids::ClaimId;
use thala_store::write::cancel_claim;

#[test]
fn m5_aud4_auto_classification_submission_and_final_approval() {
    let connection = common::seeded();
    std::env::remove_var("THALA_OP_ID");
    cancel_claim(
        &connection,
        &ClaimId::from("claim-1"),
        "without op id",
        100,
        60,
    )
    .unwrap();
    std::env::set_var("THALA_OP_ID", "1700000000000-7");
    cancel_claim(
        &connection,
        &ClaimId::from("claim-2"),
        "with op id",
        101,
        60,
    )
    .unwrap();
    std::env::remove_var("THALA_OP_ID");
    let rows: Vec<(String, Option<String>, String)> = {
        let mut statement = connection
            .prepare(
                "SELECT d.claim_id, k.op_id, d.kind FROM decisions d JOIN decision_clock k USING(decision_id)
                 ORDER BY d.claim_id",
            )
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        rows,
        vec![
            ("claim-1".to_owned(), None, "reject".to_owned()),
            (
                "claim-2".to_owned(),
                Some("1700000000000-7".to_owned()),
                "reject".to_owned()
            ),
        ]
    );
    let decided: i64 = connection
        .query_row("SELECT min(decided_unix) FROM decision_clock", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(decided > 0);
}
