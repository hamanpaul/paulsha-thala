use std::{io, path::Path, time::Instant};
use thala_domain::projection::{DoctorEntry, DoctorKind};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let connection = thala_store::connection::open_read_only(Path::new(&args[1])).unwrap();
    let state = &args[2];
    let now = Instant::now();
    let entries = vec![DoctorEntry {
        kind: DoctorKind::CoreRestartsExhausted,
        claim: None,
        job: None,
        detail: "begin".into(),
    }];
    let container = Some(DoctorEntry {
        kind: DoctorKind::DockerApiReachable,
        claim: None,
        job: None,
        detail: "end".into(),
    });
    let derived = thala_daemon::isolation_run::store_derived_doctor_entries(&connection);
    let read = now.elapsed();
    let len = derived.len();
    if args[3] == "candidate" {
        finish(state, entries, derived, container);
    } else {
        original::finish(state, entries, derived, container);
    }
    println!("{} {} {}", len, read.as_nanos(), now.elapsed().as_nanos());
}
