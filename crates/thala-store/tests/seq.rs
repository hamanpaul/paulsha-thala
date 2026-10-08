//! facts 序號測試（規格 §2.3 `seq.rs`）。

use thala_store::connection::open_in_memory;
use thala_store::seq::next_seq;

#[test]
fn facts_seq_starts_at_one_and_is_strictly_increasing() {
    let mut conn = open_in_memory().expect("open_in_memory");
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .expect("begin immediate");
    let a = next_seq(&tx).expect("first seq");
    let b = next_seq(&tx).expect("second seq");
    let c = next_seq(&tx).expect("third seq");
    tx.commit().expect("commit");
    assert_eq!((a, b, c), (1, 2, 3));

    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .expect("begin immediate");
    assert_eq!(
        next_seq(&tx).expect("seq after commit"),
        4,
        "序號跨交易持續遞增"
    );
    tx.commit().expect("commit");
}

#[test]
fn rolled_back_transaction_does_not_consume_seq() {
    let mut conn = open_in_memory().expect("open_in_memory");
    {
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .expect("begin immediate");
        assert_eq!(next_seq(&tx).expect("seq"), 1);
        // 不 commit：drop 即 rollback。
    }
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .expect("begin immediate");
    assert_eq!(next_seq(&tx).expect("seq"), 1, "rollback 的取號不得保留");
    tx.commit().expect("commit");
}
