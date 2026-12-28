use rusqlite::{params, Connection, OpenFlags, Row};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
    time::Instant,
};
use thala_domain::{
    candidate::Surface,
    digest::Digest,
    evidence::EvidenceProducer,
    gate::{Gate, GateIdentity, GateRecord},
    ids::*,
};
use thala_store::connection::StoreError;
fn fixture(c: &Connection, n: u32, len: usize) {
    c.execute_batch(SCHEMA).unwrap();
    let tx = c.unchecked_transaction().unwrap();
    let mut st = tx
        .prepare("INSERT INTO gates VALUES(?,?,?,?,?,?,?,?,?,?)")
        .unwrap();
    let mut gate = Gate {
        id: GateId::from("gate"),
        revision: GateRevision(0),
        how_to_execute: "x".repeat(len),
        required_environment: "".into(),
        evidence_surfaces: [Surface::Base, Surface::Spec].into(),
        ship_required: true,
        implementation_paths: ["src/".into(), "src/檔案".into()].into(),
    };
    let paths = serde_json::to_string(&gate.implementation_paths).unwrap();
    let surfaces = serde_json::to_string(&gate.evidence_surfaces).unwrap();
    for i in 1..=n {
        gate.revision = GateRevision(i);
        st.execute(params![
            "gate",
            i,
            &gate.how_to_execute,
            "",
            &surfaces,
            1,
            &paths,
            "abc",
            Digest::of(&gate).to_string(),
            i
        ])
        .unwrap();
    }
    drop(st);
    tx.commit().unwrap();
}
type History = (Vec<Gate>, BTreeMap<GateIdentity, CommitId>);
fn earlier(c: &Connection) -> Result<History, StoreError> {
    let records = previous::load_gate_records(c)?;
    let gates = records.iter().map(|r| r.gate.clone()).collect();
    let sources = records
        .iter()
        .map(|r| (r.gate.identity(), r.source_commit.clone()))
        .collect();
    Ok((gates, sources))
}
fn latest(c: &Connection) -> Result<History, StoreError> {
    let mut gates = Vec::new();
    let mut sources = BTreeMap::new();
    current::visit_gate_records(c, &mut |r| {
        sources.insert(r.gate.identity(), r.source_commit);
        gates.push(r.gate);
    })?;
    Ok((gates, sources))
}
fn old(c: &Connection, p: &EvidenceProducer) -> Result<Option<Gate>, StoreError> {
    let gates = previous::load_gate_records(c)?
        .into_iter()
        .map(|r| r.gate)
        .collect::<Vec<_>>();
    if let EvidenceProducer::Gate { identity } = p {
        return Ok(gates.into_iter().find(|g| g.identity() == *identity));
    }
    Ok(None)
}
fn producer(i: u32) -> EvidenceProducer {
    if i == 0 {
        return EvidenceProducer::Reviewer { round: 1 };
    }
    EvidenceProducer::Gate {
        identity: GateIdentity(Digest::of(&(GateId::from("gate"), GateRevision(i)))),
    }
}
fn verify(c: &Connection) -> usize {
    let mut count = 0;
    for i in 0..=6 {
        let p = producer(i);
        let a = old(c, &p).map_err(|e| format!("{e:?}"));
        let b = current::load_evidence_gate(c, &p).map_err(|e| format!("{e:?}"));
        assert_eq!(a, b);
        count += 1;
    }
    let a = earlier(c).map_err(|e| format!("{e:?}"));
    let b = latest(c).map_err(|e| format!("{e:?}"));
    assert_eq!(a, b);
    count + 1
}
fn check() {
    let c = Connection::open_in_memory().unwrap();
    let mut tested = 0;
    for n in 0..=5 {
        fixture(&c, n, 15);
        tested += verify(&c);
        if n > 0 {
            c.execute_batch("CREATE TEMP TABLE gates AS SELECT * FROM main.gates")
                .unwrap();
            for idx in 1..=n {
                for name in [
                    "gate_id",
                    "revision",
                    "how_to_execute",
                    "required_environment",
                    "evidence_surfaces_json",
                    "ship_required",
                    "implementation_paths_json",
                    "source_commit",
                    "content_digest",
                    "created_seq",
                ] {
                    for val in [
                        "NULL",
                        "0",
                        "-1",
                        "1.5",
                        "x'00'",
                        "CAST(x'80' AS TEXT)",
                        "'{}'",
                        "'[]'",
                        "'0'",
                        "' '",
                        "4294967296",
                        "'null'",
                        "'0\\u0031'",
                    ] {
                        let sql=format!("SAVEPOINT tmp;UPDATE temp.gates SET {name}={val} WHERE revision={idx};");
                        c.execute_batch(&sql).unwrap();
                        tested += verify(&c);
                        c.execute_batch("ROLLBACK TO tmp; RELEASE tmp").unwrap();
                    }
                }
            }
            c.execute_batch("INSERT INTO temp.gates SELECT * FROM main.gates")
                .unwrap();
            tested += verify(&c);
            c.execute_batch("DROP TABLE temp.gates").unwrap();
        }
        c.execute_batch("DROP TABLE main.gates").unwrap()
    }
    println!("{tested}");
}
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() == 1 {
        return check();
    }
    let src = &args[1];
    let mode = &args[2];
    let n = args[3].parse::<u32>().unwrap();
    if mode == "init" {
        let c = Connection::open(src).unwrap();
        return fixture(&c, n, args[4].parse::<usize>().unwrap());
    }
    let c = Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let p = producer(n);
    let start = Instant::now();
    let mut total = 0usize;
    for _ in 0..args[4].parse::<u32>().unwrap() {
        total += match &mode[..] {
            "old" => black_box(old(&c, &p).unwrap()).map_or(0, |g| g.how_to_execute.len()),
            "new" => black_box(current::load_evidence_gate(&c, &p).unwrap())
                .map_or(0, |g| g.how_to_execute.len()),
            "all0" => black_box(earlier(&c).unwrap()).0.len(),
            "all1" => black_box(latest(&c).unwrap()).0.len(),
            _ => panic!(),
        };
    }
    println!("{} {}", total, start.elapsed().as_nanos())
}
