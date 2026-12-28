use rusqlite::Connection;
use std::time::Instant;
use thala_domain::ids::Seq;
use thala_store::connection::StoreError;

const SCHEMA: &str =
    "CREATE TABLE runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)";
fn seed(c: &Connection, n: usize, width: usize) {
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "WITH RECURSIVE ids(i) AS (SELECT ?1 WHERE ?1>0 UNION ALL SELECT i-1 FROM ids WHERE i>1)
      INSERT INTO runtime_instances SELECT printf('id%08d',i),
      CASE WHEN i%2=0 THEN 'boot_epoch' ELSE 'injected' END,
      printf('%0*d',?2,i),i,i/2 FROM ids",
        rusqlite::params![n, width],
    )
    .unwrap();
}

fn verify() {
    let c = Connection::open_in_memory().unwrap();
    seed(&c, 16, 32);
    for suffix in [
        "SELECT 1",
        "INSERT INTO runtime_instances VALUES ('','injected','e',2,2)",
        "INSERT INTO runtime_instances VALUES ('id00000005','boot_epoch','',8,6)",
        "INSERT INTO runtime_instances VALUES ('id','boot\\u005fepoch','中文',9,6)",
        "INSERT INTO runtime_instances VALUES (NULL,'injected','e',1,3)",
        "INSERT INTO runtime_instances VALUES (x'ff','injected','e',1,3)",
        "INSERT INTO runtime_instances VALUES ('id',x'ff','e',1,3)",
        "INSERT INTO runtime_instances VALUES ('id','injected',cast(x'ff' AS TEXT),1,3)",
        "INSERT INTO runtime_instances VALUES ('id','injected',x'ff',1,3)",
        "INSERT INTO runtime_instances VALUES ('id','injected','e',-1,3)",
        "INSERT INTO runtime_instances VALUES ('id','injected','e',1,-1)",
        "INSERT INTO runtime_instances VALUES ('id','invalid','e',-1,NULL)",
        "INSERT INTO runtime_instances VALUES ('id','invalid',NULL,1,9)",
        "INSERT INTO runtime_instances VALUES ('id','invalid','e',1,9)",
        "INSERT INTO runtime_instances VALUES ('id','injected','e',-1,-2)",
        "DROP TABLE runtime_instances",
    ] {
        c.execute_batch("SAVEPOINT s").unwrap();
        c.execute_batch(suffix).unwrap();
        for seq in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, u64::MAX] {
            let mut restarts = Vec::new();
            let result = visit(&c, Seq(seq), &mut |a, b| {
                restarts.push((a.to_owned(), b.to_owned()))
            });
            // 讀取失敗時報表不會採用任何暫存的計數。
            println!("{:?}", result.map(|()| restarts));
        }
        c.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
    }
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return verify();
    }
    if args[0] == "seed" {
        assert!(!std::path::Path::new(&args[1]).exists());
        let c = Connection::open(&args[1]).unwrap();
        return seed(&c, args[2].parse().unwrap(), args[3].parse().unwrap());
    }
    let c =
        Connection::open_with_flags(&args[1], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let seq = Seq(args[2].parse().unwrap());
    let repeat = args[3].parse::<usize>().unwrap();
    let start = Instant::now();
    let stamp = cpu();
    let mut count = 0u64;
    let mut bytes = 0u64;
    for _ in 0..repeat {
        visit(&c, seq, &mut |a, b| {
            bytes += (a.len() + b.len()) as u64;
            count += 1;
        })
        .unwrap();
    }
    eprintln!("{} {}", start.elapsed().as_nanos(), cpu() - stamp);
    println!("{count} {bytes}");
}
