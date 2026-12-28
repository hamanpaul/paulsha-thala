use rusqlite::{params, Connection, Transaction};
use std::hint::black_box;
use thala_domain::{
    ids::{BranchName, ClaimId, CommitId, RepoId, Seq},
    merge_queue::{MergeQueue, MergeQueueEntry, MergeQueueKey, MergeQueueView},
};
use thala_store::connection::StoreError;
fn view(
    tx: &Transaction,
    key: &MergeQueueKey,
    id: &ClaimId,
    new: bool,
) -> Result<MergeQueueView, StoreError> {
    let q = if new {
        load_through(tx, key.clone(), Some(id))?
    } else {
        load(tx, key)?
    };
    Ok(q.view_for(id, CommitId::from("abc")))
}
fn trial(tx: &Transaction, key: &MergeQueueKey) {
    tx.execute_batch("CREATE TABLE merge_queue(repo,target_branch,claim_id,ready_seq);")
        .unwrap();
    let mut r = 0xaceae517d3a07017u64;
    let mut rand = || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    for n in 0..8192 {
        tx.execute("DELETE FROM merge_queue", []).unwrap();
        let mut insert = tx
            .prepare("INSERT INTO merge_queue VALUES ('r',?1,?2,?3)")
            .unwrap();
        for _ in 0..rand() % 24 {
            insert
                .execute(params![
                    if rand() % 5 != 0 { "b" } else { "else" },
                    format!("c{}", rand() % 13),
                    (rand() % 18) as i64 - if n % 4 == 0 { 3 } else { 0 }
                ])
                .unwrap();
        }
        if n % 3 == 0 {
            let bad = [
                "NULL,0",
                "CAST(x'ff' AS TEXT),3",
                "x'00',5",
                "'x',NULL",
                "'y',x'00'",
                "'z',3.4",
                "'w','hi'",
                "1,-100",
            ][rand() as usize % 8];
            tx.execute_batch(&format!("INSERT INTO merge_queue VALUES ('r','b',{bad})"))
                .unwrap();
        }
        let id = ClaimId::from(format!("c{}", rand() % 17));
        let stringify = |e: StoreError| format!("{e:?} {e}");
        assert_eq!(
            load(tx, key).map_err(stringify),
            load_through(tx, key.clone(), None).map_err(stringify)
        );
        assert_eq!(
            view(tx, key, &id, false).map_err(stringify),
            view(tx, key, &id, true).map_err(stringify)
        );
    }
    println!("8192");
}
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    let mut db = if args.len() == 1 {
        Connection::open_in_memory().unwrap()
    } else {
        Connection::open_with_flags(&args[1], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
    };
    let key = MergeQueueKey {
        repo: RepoId::from("r"),
        branch: BranchName::from("b"),
    };
    let tx = db.transaction().unwrap();
    if args.len() == 1 {
        trial(&tx, &key);
        return;
    }
    let n: usize = args[2].parse().unwrap();
    let repeat = match n {
        0..=1 => 1000,
        2..=1024 => 100,
        _ => 1,
    };
    let mut positions = vec![0, n / 2, n.saturating_sub(1), n];
    positions.dedup();
    if args.len() > 3 {
        positions.truncate(1)
    }
    for pos in positions {
        let id = ClaimId::from(format!(
            "{pos:06}{}",
            "a".repeat(if n >= 100_000 { 512 } else { 40 })
        ));
        if args.len() > 3 {
            let new = args[3] == "after";
            let got = view(&tx, &key, &id, new).unwrap();
            assert_eq!(got.position, Some(0));
            println!("{} {}", n, got.is_head);
            return;
        }
        let before = view(&tx, &key, &id, false).unwrap();
        assert_eq!(before, view(&tx, &key, &id, true).unwrap());
        assert_eq!(before.position, (pos < n).then_some(pos));
        let mut durations = [Vec::new(), Vec::new()];
        for i in 0..9 {
            for p in [i % 2, 1 - i % 2] {
                let t = cpu();
                for _ in 0..repeat {
                    black_box(view(&tx, &key, &id, p == 1).unwrap());
                }
                durations[p].push((cpu() - t) / repeat);
            }
        }
        for d in &mut durations {
            d.sort_unstable();
        }
        println!(
            "rows-{n}-index-{pos} {} {}",
            durations[0][4], durations[1][4]
        );
    }
}
