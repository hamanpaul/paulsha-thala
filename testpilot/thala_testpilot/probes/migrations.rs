use rusqlite::Connection;
use std::time::Instant;
use thala_store::migrate::{migrate_with, MIGRATIONS};

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let terminated: Vec<_> = MIGRATIONS
        .iter()
        .map(|(revision, sql)| (*revision, format!("{sql}\0")))
        .collect();
    let scripts: Vec<_> = terminated
        .iter()
        .map(|(rev, sql)| (*rev, sql.as_str()))
        .collect();
    let migrations = match args[0].as_str() {
        "plain" => MIGRATIONS,
        "nul" => &scripts,
        _ => panic!("不支援的 SQL 輸入"),
    };
    let rounds = args[1].parse::<usize>().unwrap();
    let mut last = None;
    let start = Instant::now();
    for _ in 0..rounds {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        db.pragma_update(None, "recursive_triggers", "ON").unwrap();
        migrate_with(&mut db, migrations, None).unwrap();
        last = Some(db);
    }
    let ns = start.elapsed().as_nanos();
    let db = last.unwrap();
    let mut stmt = db
        .prepare(
            "SELECT 'main',type,name,tbl_name,sql FROM sqlite_master
         UNION ALL SELECT 'temp',type,name,tbl_name,sql FROM sqlite_temp_master
         ORDER BY 1,2,3,4,5",
        )
        .unwrap();
    let objects = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(!objects.is_empty());
    for key in ["foreign_keys", "recursive_triggers", "user_version"] {
        let value: u32 = db.pragma_query_value(None, key, |r| r.get(0)).unwrap();
        let expected = if key == "user_version" {
            migrations.last().unwrap().0
        } else {
            1
        };
        assert_eq!(value, expected);
    }
    println!("{} {}", ns, objects.len());
    println!("{}", serde_json::to_string(&objects).unwrap());
}
