use std::time::Instant;
use thala_domain::release::SchemaRangeRecord;
use thala_store::connection::{open_checked, open_path};
use thala_store::facts::{
    load_claim_facts_with_runtime, load_open_claims, load_runtime_agent_observations,
};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let path = std::path::Path::new(&args[1]);
    let count: usize = args[2].parse().unwrap();
    let mode = args[3].as_str();
    let alt = open_path(path).unwrap();
    let max = thala_store::migrate::MIGRATIONS.last().unwrap().0;
    let s = SchemaRangeRecord {
        readable_min: 6,
        readable_max: max,
        writable_min: 6,
        writable_max: max,
        migrates_to: None,
    };
    let c = open_checked(path, &s, mode != "ro").unwrap();
    if let Some(cap) = args.get(4).filter(|cap| *cap != "default") {
        c.set_prepared_statement_cache_capacity(cap.parse().unwrap());
    }
    let open = load_open_claims(&c).unwrap();
    assert_eq!(open.len(), 1);
    let started = Instant::now();
    let read =
        || load_claim_facts_with_runtime(&c, &open[0].id, "bench-runtime", 1_700_000_000).unwrap();
    let one = read();
    let first = started.elapsed().as_nanos();
    let all = load_runtime_agent_observations(&c).unwrap();
    let mut loop_ns = 0;
    for _ in 0..count {
        match mode {
            "cross" => {
                alt.execute_batch("BEGIN IMMEDIATE;CREATE TABLE IF NOT EXISTS perf(n INTEGER);INSERT INTO perf VALUES(1);COMMIT;").unwrap();
            }
            "self" => {
                c.execute_batch("BEGIN IMMEDIATE;CREATE TABLE IF NOT EXISTS perf(n INTEGER);INSERT INTO perf VALUES(1);COMMIT;").unwrap();
            }
            "immediate" => c.execute_batch("BEGIN IMMEDIATE").unwrap(),
            "empty-write" => c.execute_batch("BEGIN IMMEDIATE;COMMIT").unwrap(),
            "deferred" => c.execute_batch("BEGIN DEFERRED").unwrap(),
            "checked" | "ro" => (),
            _ => panic!("bad mode"),
        };
        let now = Instant::now();
        if mode != "immediate" && mode != "deferred" {
            assert_eq!(read(), one);
        } else {
            assert_eq!(load_runtime_agent_observations(&c).unwrap(), all);
        }
        loop_ns += now.elapsed().as_nanos();
        if mode == "immediate" || mode == "deferred" {
            c.execute_batch("ROLLBACK").unwrap();
        }
    }
    assert_eq!(load_runtime_agent_observations(&c).unwrap(), all);
    if args.get(4).is_some() {
        eprintln!("{one:?} {all:?}");
    }
    println!(
        "{} {} {} {} {}",
        first,
        loop_ns,
        count,
        all.0.len(),
        all.1.len()
    );
}
