use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{env, time::Instant};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let db = Connection::open_with_flags(&args[0], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let name = args[1].as_str();
    assert_eq!(args[2], "ids");
    let iters = args[3].parse::<usize>().unwrap();
    let reverse = name == "checked-reverse";
    if reverse {
        db.pragma_update(None, "reverse_unordered_selects", true)
            .unwrap();
    }
    // 只在 pages 量測中更動唯讀連線。檔案映射搭配小快取，另有相同快取上限的對照。
    let cache = name.strip_prefix("cache");
    let map = name.strip_prefix("map");
    if let Some(amount) = cache {
        db.pragma_update(None, "cache_size", -amount.parse::<i64>().unwrap())
            .unwrap();
    }
    if let Some(amount) = map {
        let bytes = amount.parse::<i64>().unwrap() * 1024;
        db.pragma_update(None, "cache_size", -64).unwrap();
        db.pragma_update(None, "mmap_size", bytes).unwrap();
        let actual: i64 = db
            .pragma_query_value(None, "mmap_size", |r| r.get(0))
            .unwrap();
        assert_eq!(actual, bytes);
    }
    let by_seq = name == "by-seq" || cache.is_some() || map.is_some();
    let predicate = "(NOT EXISTS (SELECT snapshot_id FROM isolated_snapshots)
        OR NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id))";
    for (index, cond) in [
        "",
        "s.kind = 'quota' AND ",
        "s.kind = 'agent_capability' AND ",
    ]
    .iter()
    .enumerate()
    {
        let sorted = format!("SELECT s.snapshot_id FROM snapshots s WHERE {cond}{predicate} ORDER BY s.observed_seq, s.snapshot_id");
        let index_hint = if by_seq { "" } else { "NOT INDEXED" };
        let order = if by_seq && index != 0 {
            "ORDER BY s.observed_seq"
        } else {
            ""
        };
        let scan = format!("SELECT s.snapshot_id, s.observed_seq FROM snapshots s {index_hint} WHERE {cond}{predicate} {order}");
        let mut hash = Sha256::new();
        let mut times = Vec::new();
        let mut cpu_times = Vec::new();
        let mut count = 0;
        for iter in 0..=iters {
            let t = Instant::now();
            let start_cpu = cpu();
            let update = |h: &mut Sha256, id: &str| {
                if iter == 0 {
                    h.update((id.len() as u64).to_le_bytes());
                    h.update(id);
                }
                std::hint::black_box(id);
            };
            let original = |h: &mut Sha256| {
                if iter == 0 {
                    *h = Sha256::new();
                }
                let mut st = db.prepare(&sorted).unwrap();
                let mut rows = st.query([]).unwrap();
                let mut n = 0;
                while let Some(row) = rows.next().unwrap() {
                    update(h, row.get_ref(0).unwrap().as_str().unwrap());
                    n += 1;
                }
                n
            };
            let n = if name == "empty" {
                original(&mut hash)
            } else {
                let mut st = db.prepare(&scan).unwrap();
                let mut rows = st.query([]).unwrap();
                let n = ordered_ids(&mut rows, |id| update(&mut hash, id)).unwrap();
                assert_eq!(n.is_none(), reverse, "第 {index} 組未走預期的掃描路徑");
                n.unwrap_or_else(|| original(&mut hash))
            };
            if iter == 0 {
                count = n;
            } else {
                cpu_times.push(cpu() - start_cpu);
                times.push(t.elapsed().as_nanos());
                assert_eq!(n, count);
            }
        }
        times.sort_unstable();
        cpu_times.sort_unstable();
        println!(
            "{index} {count} {:x} {} {}",
            hash.finalize(),
            times[iters / 2],
            cpu_times[iters / 2]
        );
    }
}
