use m5::{subtree_budgets_and_ledger, subtree_claims};
use rusqlite::{params, Connection, Row};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::{hint::black_box, time::Instant};
use thala_domain::{
    budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, SettlementKey, Units},
    ids::{BudgetId, ClaimId, JobId, LedgerEntryId, ReservationId, Seq},
    job::JobRef,
};
#[allow(unused_imports)]
use thala_store::connection::{self, StoreError};
fn seed(
    case: usize,
    n: usize,
    count: usize,
    rows: usize,
    extra: usize,
    mixed: bool,
) -> (Connection, Vec<(ClaimId, bool)>) {
    let c = Connection::open_in_memory().unwrap();
    if mixed && case % 4 == 1 {
        c.execute_batch("PRAGMA encoding='UTF-16le'").unwrap()
    }
    if mixed && case % 4 == 2 {
        c.execute_batch("PRAGMA encoding='UTF-16be'").unwrap()
    }
    c.execute_batch("CREATE TABLE claims(claim_id TEXT PRIMARY KEY,parent_claim_id TEXT,closure_kind TEXT);
      CREATE TABLE budgets(budget_id TEXT PRIMARY KEY,scope TEXT,claim_id TEXT,preparation_id TEXT,round_no INTEGER,provider TEXT,limit_units INTEGER);
      CREATE TABLE budget_ledger(entry_id TEXT PRIMARY KEY,budget_id TEXT,reservation_id TEXT,kind TEXT,amount INTEGER,job_id TEXT,attempt INTEGER,settlement_key TEXT UNIQUE, seq INTEGER);
      CREATE INDEX budget_ledger_reservation ON budget_ledger(reservation_id,seq);
      BEGIN;
      INSERT INTO budgets VALUES ('B001','api',NULL,NULL,NULL,'x',100),('ZZZ','api',NULL,NULL,NULL,'p',77),('!','preparation',NULL,'x',NULL,NULL,33);
      INSERT INTO budget_ledger VALUES ('api','B001','r','bad',-1,NULL,NULL,NULL,0);").unwrap();
    {
        let mut cc = c.prepare("INSERT INTO claims VALUES(?,?,?)").unwrap();
        let mut bc = c
            .prepare("INSERT INTO budgets VALUES(?,?,?,NULL,?,NULL,?)")
            .unwrap();
        let mut lc = c
            .prepare("INSERT INTO budget_ledger VALUES(?,?,?,?,?,?,?,?,?)")
            .unwrap();
        let mut next = (case as u64).wrapping_mul(22695477).wrapping_add(17);
        let mut roll = |k: u64| {
            next = next
                .wrapping_mul(2862933555777941757)
                .wrapping_add(3037000493);
            (next >> 32) % k
        };
        for i in 0..(n + extra) {
            let prefix = if mixed {
                [
                    "\0", ".", " \t", "😀", "α", "\u{fefe}", "\u{0410}", "a", "❣", "'", ",?)\0",
                    "a\0b",
                ][roll(12) as usize]
            } else {
                ""
            };
            let id = if i == 0 && n > 0 {
                "aa".to_string()
            } else {
                format!("{prefix}c{i:04}")
            };
            let p = if i > 0 && i < n { Some("aa") } else { None };
            let closed = if i % 4 == 3 { None } else { Some("done") };
            cc.execute(params![id, p, closed]).unwrap();
            for j in 0..count {
                let idx = i * count + j;
                let b = format!(
                    "{}B{:04}",
                    if mixed { prefix } else { "" },
                    n.wrapping_add(extra) * count - idx + 8
                );
                let scope = if j == 0 { "claim" } else { "round" };
                let round = if j == 0 { None } else { Some(j as i64) };
                bc.execute(params![b, scope, id, round, idx + 5]).unwrap();
                for k in 0..rows {
                    let job = if k % 4 < 2 {
                        Some(format!("job-{idx}"))
                    } else {
                        None
                    };
                    let attempt = if k % 3 == 2 { None } else { Some(1) };
                    let key = if k % 3 == 0 {
                        Some(format!("key-{idx}-{k}"))
                    } else {
                        None
                    };
                    let kind = if k % 3 == 0 { "settle" } else { "reserve" };
                    let seq = if mixed { roll(4) } else { (k / 3) as u64 };
                    lc.execute(params![
                        format!("{prefix}e{idx}-{}", rows - k),
                        b,
                        format!("r{idx}"),
                        kind,
                        k,
                        job,
                        attempt,
                        key,
                        seq
                    ])
                    .unwrap();
                }
            }
        }
    }
    c.execute_batch("COMMIT").unwrap();
    if mixed && case < 2048 {
        let edit=match case%37 {
            1 => "UPDATE budgets SET scope='what' WHERE rowid=4",
            2 => "UPDATE budgets SET limit_units=-1 WHERE rowid=7",
            3 => "UPDATE budgets SET provider=NULL WHERE budget_id='B001'",
            4 => "UPDATE budgets SET limit_units=-1 WHERE budget_id='ZZZ';UPDATE budgets SET scope='bad' WHERE rowid=5",
            5 => "UPDATE budgets SET round_no=-7 WHERE rowid=8",
            6 => "UPDATE budgets SET budget_id=NULL WHERE rowid=5",
            7 => "UPDATE budgets SET limit_units='NaN' WHERE rowid=7",
            8 => "UPDATE budgets SET scope='preparation',preparation_id='xyz' WHERE rowid=4",
            9 => "UPDATE budgets SET scope='api',provider='qux' WHERE rowid=5",
            10 => "UPDATE budgets SET scope=CAST(X'80FF' AS TEXT) WHERE rowid=4",
            11 => "UPDATE budgets SET preparation_id=X'80FF' WHERE rowid=7",
            12 => "UPDATE budget_ledger SET amount=-1 WHERE rowid=2",
            13 => "UPDATE budget_ledger SET amount='X' WHERE rowid=10",
            14 => "UPDATE budget_ledger SET job_id=X'80FF' WHERE rowid=3",
            15 => "UPDATE budget_ledger SET settlement_key=X'80FF' WHERE rowid=6",
            16 => "UPDATE budget_ledger SET entry_id=NULL WHERE rowid=5",
            17 => "UPDATE budget_ledger SET kind='missing' WHERE rowid=7",
            18 => "UPDATE budget_ledger SET kind=NULL WHERE rowid=8",
            19 => "UPDATE budget_ledger SET attempt=-1 WHERE rowid=13",
            20 => "UPDATE budget_ledger SET reservation_id=NULL WHERE rowid=15",
            21 => "UPDATE budget_ledger SET seq=-3 WHERE rowid=8",
            22 => "UPDATE budget_ledger SET seq=-2 WHERE rowid=26;UPDATE budget_ledger SET kind='missing' WHERE rowid=4;UPDATE budget_ledger SET amount=-1 WHERE rowid=10",
            23 => "UPDATE budget_ledger SET kind='bad' WHERE rowid=4;UPDATE budgets SET limit_units=-2 WHERE rowid=13",
            24 => "UPDATE budgets SET provider=NULL WHERE budget_id='ZZZ';UPDATE budgets SET limit_units=-1 WHERE rowid=4",
            25 => "UPDATE budget_ledger SET seq=CAST(X'80FF' AS TEXT) WHERE rowid=15",
            26 => "UPDATE budgets SET scope='round',round_no=NULL WHERE rowid=7",
            27 => "UPDATE budgets SET preparation_id=88 WHERE rowid=6",
            28 => "UPDATE budgets SET round_no=4294967296 WHERE rowid=5",
            29 => "UPDATE budget_ledger SET attempt=4294967296 WHERE rowid=4",
            _ => "",
        };
        c.execute_batch(edit).unwrap();
    }
    let claims = subtree_claims(&c, &ClaimId::from("aa")).unwrap();
    assert_eq!(claims.len(), n);
    (c, claims)
}
fn main() {
    let args = std::env::args()
        .skip(1)
        .map(|v| v.parse::<usize>().unwrap())
        .collect::<Vec<_>>();
    if args.is_empty() {
        for case in 0..2060 {
            let n = if case < 2048 {
                (case * 29 + 3) % 10
            } else {
                [63, 64, 65, 127, 128, 129, 255, 256, 257, 511, 512, 513][case - 2048]
            };
            let count = if case < 2048 { case * 3 % 4 } else { 2 };
            let (c, claims) = seed(
                case,
                n,
                count,
                if case < 2048 { (case * 23 + 2) % 5 } else { 2 },
                case % 5,
                true,
            );
            match subtree_budgets_and_ledger(&c, &claims) {
                Ok((budgets, ledger)) => println!("{case} ok {budgets:?} {ledger:?}"),
                Err(e) => println!("{case} err {e:?} {e}"),
            }
        }
        return;
    }
    let (c, claims) = seed(0, args[0], args[1], args[2], args[3], false);
    let start = Instant::now();
    let mut total = 0;
    for _ in 0..args[4] {
        let (bs, ls) = black_box(subtree_budgets_and_ledger(&c, &claims).unwrap());
        total += bs.len() + ls.len();
    }

    eprintln!("{}", start.elapsed().as_nanos());
    let (bs, ls) = subtree_budgets_and_ledger(&c, &claims).unwrap();
    assert_eq!(total, args[4] * (bs.len() + ls.len()));
    println!("{bs:?} {ls:?}");
}
