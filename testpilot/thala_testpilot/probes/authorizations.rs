use rusqlite::{params, Connection};
use std::hint::black_box;
use std::time::Instant;
use thala_domain::ids::ClaimId;
use thala_store::facts::load_authorization_revisions;
use thala_testkit::builders::ClaimFactsBuilder;

fn create_db() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch("
 CREATE TABLE child_claim_spawns (child_claim_id TEXT PRIMARY KEY, child_name TEXT, source TEXT, decision_id TEXT, child_authorization_digest TEXT, parent_authorization_version INTEGER, budget_units INTEGER, parent_reservation_id TEXT, intent_digest TEXT, recorded_unix INTEGER, recorded_seq INTEGER, parent_claim_id TEXT);
 CREATE TABLE authorization(claim_id TEXT,version INTEGER,content_json TEXT,created_seq INTEGER,PRIMARY KEY(claim_id,version));
 CREATE TABLE scheduling_events(kind TEXT,claim_id TEXT,authorization_version INTEGER,recorded_seq INTEGER UNIQUE);
 CREATE INDEX scheduling_events_claim_seq ON scheduling_events(claim_id, recorded_seq);
 CREATE INDEX scheduling_events_kind_seq ON scheduling_events(kind, recorded_seq);
 CREATE TABLE decisions(claim_id TEXT,kind TEXT,content_json TEXT);
 ").unwrap();
    c
}
fn prepare(c: &Connection, case: u32, n: u32, m: u32, pattern: &str) {
    let sample = pattern == "mixed";
    let seed = case.wrapping_mul(362437).wrapping_add(911);
    let mut state = seed;
    let mut take = |x: u32| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 8) % x
    };
    let mut a = ClaimFactsBuilder::new("x").build().authorization;
    if !sample || case % 5 != 0 {
        let h = "a".repeat(64);
        c.execute(
            "INSERT INTO child_claim_spawns VALUES ('c','child',?1,'d',?2,1,1,'r',?2,1,1,'p')",
            params![
                if sample && case % 89 == 13 {
                    "other"
                } else {
                    "parent_allowance"
                },
                h
            ],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO scheduling_events VALUES (?1,'c',?2,0)",
        params![
            if sample && case % 16 == 4 {
                "other"
            } else {
                "authorization_restored"
            },
            if sample { 1 + take(n + 2) } else { 1 }
        ],
    )
    .unwrap();
    let mut stmt = c
        .prepare("INSERT INTO authorization VALUES (?,?,?,?)")
        .unwrap();
    let mut event = 1;
    let mut choice = c
        .prepare("INSERT INTO decisions VALUES (?1,'authorization_changed',?2)")
        .unwrap();
    let mut sched = c
        .prepare("INSERT INTO scheduling_events VALUES ('authorization_restored',?,? ,?)")
        .unwrap();
    for (who, limit) in [("p", m), ("c", n)] {
        for i in 1..=limit {
            let mut seq = if sample {
                take(n + m + 1) as i64
            } else {
                i64::from(i) * 2 + i64::from(who == "p")
            };
            let mut json = if sample {
                a.version = if take(4) == 1 { take(19) } else { i };
                a.retry_limit = take(3);
                a.cancel_running_on_tighten = take(3) == 1;
                if take(2) == 0 {
                    a.allowed_agent_models.truncate(1);
                }
                serde_json::to_string(&a).unwrap()
            } else {
                a.version = i;
                a.retry_limit = if pattern == "derived" && who == "p" {
                    i % 3
                } else {
                    1
                };
                serde_json::to_string(&a).unwrap()
            };
            if sample && take(110) == 1 {
                seq = -3;
            }
            if sample && take(99) == 1 {
                json = "{}".into();
            }
            stmt.execute(params![who, i, json, seq]).unwrap();
            if (sample && take(7) == 1) || (pattern == "many" && i % 4 == 0) {
                sched.execute(params![who, i, event]).unwrap();
                event += 1;
            }
            if (sample && take(7) == 2) || (pattern == "many" && i % 3 == 0) {
                choice
                    .execute(params![
                        who,
                        serde_json::json!({"authorization_changed":{"version":i}}).to_string()
                    ])
                    .unwrap();
            }
        }
    }
    if pattern == "unrelated" {
        for _ in 0..4096 {
            choice.execute(params!["z", "{}"]).unwrap();
        }
    }
    if !sample {
        return;
    }
    match case % 23 {
        1 => c.execute_batch("UPDATE authorization SET content_json=X'80FF' WHERE version=2;"),
        2 => c.execute_batch(
            "UPDATE authorization SET content_json=CAST(X'80FF' AS TEXT) WHERE version=3;",
        ),
        3 => c.execute_batch("UPDATE authorization SET created_seq='NaN' WHERE version=2;"),
        4 => c.execute_batch("DELETE FROM scheduling_events;"),
        5 => c.execute_batch("INSERT INTO decisions VALUES ('p','authorization_changed','{');"),
        6 => c.execute_batch("UPDATE child_claim_spawns SET budget_units=-1;"),
        7 => c.execute_batch("INSERT INTO decisions VALUES ('c','authorization_changed','bad');"),
        8 => c.execute_batch("UPDATE authorization SET created_seq=2;"),
        9 => c.execute_batch("UPDATE authorization SET created_seq=2 WHERE claim_id='c';"),
        10 => c.execute_batch("UPDATE authorization SET created_seq=5 WHERE claim_id='p';"),
        11 => c.execute_batch("UPDATE authorization SET content_json=NULL WHERE version=4;"),
        12 => c.execute_batch("UPDATE child_claim_spawns SET parent_claim_id='c';"),
        _ => Ok(()),
    }
    .unwrap();
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let id = ClaimId::from("c");
    if args.is_empty() {
        for case in 0..4096 {
            let c = create_db();
            prepare(
                &c,
                case,
                (case * 13 + 1) % 17,
                (case * 17 + 5) % 23,
                "mixed",
            );
            match load_authorization_revisions(&c, &id) {
                Ok(rs) => println!("{case} ok {}", serde_json::to_string(&rs).unwrap()),
                Err(e) => println!("{case} err {:?}", format!("{e:?} {e}")),
            }
        }
        return;
    }
    let c = create_db();
    prepare(
        &c,
        1,
        args[0].parse().unwrap(),
        args[1].parse().unwrap(),
        &args[2],
    );
    let mut sum = 0;
    let start = Instant::now();
    for _ in 0..args[3].parse::<usize>().unwrap() {
        let rows = black_box(load_authorization_revisions(&c, &id).unwrap());
        sum += rows.len();
    }
    println!("{sum} {}", start.elapsed().as_nanos());
}
