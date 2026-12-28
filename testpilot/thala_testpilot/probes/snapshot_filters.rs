use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{env, time::Instant};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let db = Connection::open_with_flags(&args[0], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let name = args[1].as_str();
    let compute = args[2].as_str() == "body";
    let iters = args[3].parse::<usize>().unwrap();
    let original =
        "NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)";
    let predicate = match name {
        "current" | "table" | "sort" => original.to_string(),
        "join" => "i.snapshot_id IS NULL".into(),
        "empty" | "empty-sort" | "empty-table" => format!("(NOT EXISTS (SELECT snapshot_id FROM isolated_snapshots) OR {original})"),
        "inverse" => "(s.snapshot_id IS NULL OR s.snapshot_id NOT IN (SELECT snapshot_id FROM isolated_snapshots WHERE snapshot_id IS NOT NULL))".into(),
        _ => panic!(),
    };
    let from = match name {
        "join" => "snapshots s LEFT JOIN isolated_snapshots i ON i.snapshot_id = s.snapshot_id",
        "table" | "empty-table" => "snapshots s NOT INDEXED",
        _ => "snapshots s",
    };
    // 一元加號保留欄位值，讓兩個排序欄位一次完成排序。
    let order = match name {
        "sort" | "empty-sort" => "+s.observed_seq, s.snapshot_id",
        _ => "s.observed_seq, s.snapshot_id",
    };
    let cols = if compute {
        "s.snapshot_id, s.observed_seq, s.body_json, s.body_digest"
    } else {
        "s.snapshot_id"
    };
    for (index, cond) in [
        "",
        "s.kind = 'quota' AND ",
        "s.kind = 'agent_capability' AND ",
    ]
    .iter()
    .enumerate()
    {
        if compute && index == 0 {
            continue;
        }
        let sql = format!("SELECT {cols} FROM {from} WHERE {cond}{predicate} ORDER BY {order}");
        // 首輪對所有欄位算摘要。正式計時同樣走完三組查詢與欄位解析。
        let mut hash = Sha256::new();
        let mut times = Vec::new();
        let mut cpu_times = Vec::new();
        let mut count = 0usize;
        for iter in 0..=iters {
            let t = Instant::now();
            let start_cpu = cpu();
            let mut st = db.prepare(&sql).unwrap();
            let mut rows = st.query([]).unwrap();
            let mut n = 0usize;
            while let Some(row) = rows.next().unwrap() {
                let id = row.get_ref(0).unwrap().as_str().unwrap();
                if iter == 0 {
                    hash.update((id.len() as u64).to_le_bytes());
                    hash.update(id);
                }
                if compute {
                    let body = row.get_ref(2).unwrap().as_str().unwrap();
                    let digest = row.get_ref(3).unwrap().as_str().unwrap();
                    let seq = row.get::<_, i64>(1).unwrap();
                    if iter == 0 {
                        hash.update(seq.to_le_bytes());
                        for col in [body, digest] {
                            hash.update((col.len() as u64).to_le_bytes());
                            hash.update(col);
                        }
                    }
                    std::hint::black_box((body, digest, seq));
                }
                std::hint::black_box(id);
                n += 1;
            }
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
