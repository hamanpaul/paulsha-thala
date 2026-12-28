use rusqlite::Connection;
use std::collections::BTreeSet;
use std::hint::black_box;
use std::time::Instant;
use thala_store::connection::StoreError;
use thala_store::facts::{judgment_provider_usage, load_judgment_provider_calls};

fn seed(c: &Connection, n: usize, providers: usize, width: usize) {
    c.execute_batch(
        "CREATE TABLE judgment_provider_calls(
        call_id, provider_id, provider_kind, shadow_id, attempt, outcome, http_status,
        started_unix_ms, finished_unix_ms, local_addr, proxy_event_id, endpoint_host, model,
        input_tokens,output_tokens,cost_micros,cost_estimated,deferral,recorded_seq);
        CREATE INDEX calls ON judgment_provider_calls(provider_id, started_unix_ms);",
    )
    .unwrap();
    c.execute("WITH RECURSIVE rows(i) AS (SELECT 1 WHERE ?1>0 UNION ALL SELECT i+1 FROM rows WHERE i<?1)
        INSERT INTO judgment_provider_calls
        SELECT 'call-'||i,'p'||(i%?2),'jev','s'||i,1,'timeout',NULL,
          1698796832768-i,1698796833768-i,'localhost:8080','event-'||i,'example.invalid',printf('%0*d',?3,i),
          i,i/2,i%4,0,NULL,i FROM rows",rusqlite::params![n,providers,width]).unwrap();
}

fn verify() {
    let c = Connection::open_in_memory().unwrap();
    seed(&c, 8, 2, 12);
    let cols = [
        "call_id",
        "provider_id",
        "provider_kind",
        "shadow_id",
        "attempt",
        "outcome",
        "http_status",
        "started_unix_ms",
        "finished_unix_ms",
        "local_addr",
        "proxy_event_id",
        "endpoint_host",
        "model",
        "input_tokens",
        "output_tokens",
        "cost_micros",
        "cost_estimated",
        "deferral",
        "recorded_seq",
    ];
    for col in cols {
        for value in [
            "NULL",
            "-1",
            "0",
            "400",
            "65535",
            "65536",
            "4294967296",
            "''",
            "'測試'",
            "'disabled'",
            "'timeout'",
            "x'ff'",
            "cast(x'ff' as text)",
            "3.14",
        ] {
            c.execute_batch(&format!("SAVEPOINT bad;UPDATE judgment_provider_calls SET {col}={value} WHERE call_id='call-8'")).unwrap();
            let names = ids(&c);
            let calls = load_judgment_provider_calls(&c);
            match (names, calls) {
                (Ok(names), Ok(calls)) => {
                    assert_eq!(
                        names,
                        calls.iter().map(|call| call.provider_id.clone()).collect()
                    );
                    let entry = calls
                        .iter()
                        .find(|call| call.shadow == "s8" || call.call_id == "call-8")
                        .unwrap();
                    println!("{names:?} {entry:?}");
                }
                (Err(a), Err(b)) => {
                    assert_eq!(format!("{a:?}"), format!("{b:?}"));
                    println!("error");
                }
                _ => panic!("provider 清單與完整紀錄的結果不一致"),
            }
            c.execute_batch("ROLLBACK TO bad;RELEASE bad;").unwrap();
        }
    }
    for now in [
        0,
        1,
        3_600_000,
        1698796799999,
        1698796800000,
        1698796832768,
        1698800432768,
        1698800432769,
        1699999999997,
        1700000000000,
        1700003600000,
        1700003600001,
        u64::MAX,
    ] {
        for name in ["p0", "p1", "other"] {
            println!("{:?}", judgment_provider_usage(&c, name, now).unwrap());
        }
    }
    // sum 的整數溢位及非整數欄位會留下具體的 SQLite 錯誤，包含欄位名稱。
    for cost in [
        "0",
        "-1",
        "1.25",
        "x'ff'",
        "'abc'",
        "NULL",
        "9223372036854775807",
    ] {
        c.execute_batch(&format!("SAVEPOINT money;UPDATE judgment_provider_calls SET cost_micros={cost} WHERE provider_id='p0'")).unwrap();
        for now in [1698796800000, 1698800400000, 1700000000000] {
            println!("{:?}", judgment_provider_usage(&c, "p0", now));
        }
        c.execute_batch("ROLLBACK TO money;RELEASE money;").unwrap();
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
        return seed(
            &c,
            args[2].parse().unwrap(),
            args[3].parse().unwrap(),
            args[4].parse().unwrap(),
        );
    }
    let c =
        Connection::open_with_flags(&args[1], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let repeat = args[2].parse::<usize>().unwrap();
    let start = Instant::now();
    let stamp = cpu();
    let mut sum = 0u64;
    for _ in 0..repeat {
        match args[0].as_str() {
            "ids" => sum += black_box(ids(&c).unwrap()).len() as u64,
            "records" => sum += black_box(load_judgment_provider_calls(&c).unwrap()).len() as u64,
            "usage" | "month" | "border" => {
                let now = match args[0].as_str() {
                    "month" => 1700000000000,
                    "border" => 1698796832768,
                    _ => 1698800400000,
                };
                let (calls, cost) = judgment_provider_usage(&c, "p0", now).unwrap();
                sum += u64::from(calls) + cost;
            }
            _ => unreachable!(),
        }
    }
    eprintln!("{} {}", start.elapsed().as_nanos(), cpu() - stamp);
    println!("{sum}");
}
