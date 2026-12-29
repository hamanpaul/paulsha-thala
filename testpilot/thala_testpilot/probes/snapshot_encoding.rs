use rusqlite::{Connection, OpenFlags};
use std::hint::black_box;
use std::time::Instant;
use thala_domain::{
    agent::DiscoveryRecord, authorization::AgentModel, digest::canonical_json,
    resource::SubscriptionAvailability, snapshot::SnapshotBody,
};
// 候選版取自 snapshot.rs。逐筆比較原本的 JSON 鍵序，包括可省略的欄位。
trait Canonical {
    fn append_canonical(&self, bytes: &mut Vec<u8>);
}
fn append_canonical_json(bytes: &mut Vec<u8>, value: &SnapshotBody) {
    serde_json::to_writer(bytes, &serde_json::to_value(value).unwrap()).unwrap();
}
fn prepare(body: &SnapshotBody, direct: bool, out: &mut Vec<u8>) {
    if direct {
        body.append_canonical(out);
    } else {
        append_canonical_json(out, body);
    }
}
fn main() {
    let mut args = std::env::args().skip(1);
    let c = Connection::open_with_flags(args.next().unwrap(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap();
    let kind = args.next().unwrap();
    let rounds: usize = args.next().unwrap().parse().unwrap();
    let mut stmt = c
        .prepare("SELECT body_json FROM snapshots WHERE kind=?1 ORDER BY observed_seq,snapshot_id")
        .unwrap();
    let mut rows = stmt.query([&kind]).unwrap();
    let mut values = vec![];
    let mut total = 0;
    while let Some(row) = rows.next().unwrap() {
        let raw = row.get::<_, String>(0).unwrap();
        let body: SnapshotBody = serde_json::from_str(&raw).unwrap();
        let want = canonical_json(&body);
        for mode in [false, true] {
            let mut out = vec![];
            prepare(&body, mode, &mut out);
            assert_eq!(want, out);
        }
        total += want.len();
        values.push(body);
    }
    assert!(!values.is_empty());
    eprintln!("checked {} {} {}", kind, values.len(), total);
    for round in 0..rounds {
        for offset in 0..4 {
            let mode = (offset + round) % 4;
            let now = Instant::now();
            let mut out = Vec::with_capacity(128);
            let mut size = 0;
            for item in &values {
                if mode < 2 {
                    out = Vec::with_capacity(128)
                } else {
                    out.clear();
                }
                prepare(black_box(item), mode % 2 > 0, &mut out);
                size += black_box(&out).len();
            }
            let ns = now.elapsed().as_nanos();
            assert_eq!(total, size);
            println!("{} {} {} {}", kind, round, mode, ns);
        }
    }
}
