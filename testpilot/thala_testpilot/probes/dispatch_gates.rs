// 兩版各自連結同一版號的 store 和 domain，寫入的歷史由 TestPilot 共用。
use rusqlite::{Connection, OpenFlags};
use std::{env, hint::black_box, time::Instant};
use thala_store::facts::load_dispatch_gates;

fn main() {
    let args: Vec<_> = env::args().collect();
    if args[1] == "check" {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE dispatch_gates(gate_id, reason, opened_seq, closed_seq, detail)",
        )
        .unwrap();
        let values = [
            "'drain', 1, 2, '已關閉'",
            "'intake_closed', 1, NULL, '收件'",
            "'release_switch', 1, NULL, '切換'",
            r#"'dr\u0061in', 1, 2, '跳脫'"#,
            "'?', 1, NULL, ''",
            "'?', 1, -1, ''",
            "'drain', -1, 3, ''",
            "'drain', 1, -2, ''",
            "X'31', 1, 2, ''",
            "'drain', 'x', 3, ''",
            "'drain', 1, X'31', ''",
            "'drain', 1, 2, NULL",
            "'drain', 1, 2, CAST(X'FF' AS TEXT)",
        ];
        for a in values {
            for b in values {
                db.execute_batch(&format!(
                    "DELETE FROM dispatch_gates; INSERT INTO dispatch_gates VALUES ('b',{b}),('a',{a})"
                )).unwrap();
                println!("{:?} {:?}", load_dispatch_gates(&db), open_gates(&db));
            }
        }
        return;
    }
    let db = Connection::open_with_flags(&args[1], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let repetitions = args[2].parse::<usize>().unwrap();
    let start = Instant::now();
    for _ in 0..repetitions {
        let gates = open_gates(&db).unwrap();
        assert_eq!(gates.len(), 2);
        black_box(gates);
    }
    let ns = start.elapsed().as_nanos();
    println!("{:?}", open_gates(&db).unwrap());
    eprintln!("{ns}");
}
