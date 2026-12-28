use std::{path::Path, time::Instant};
use thala_daemon::envelope_io::write_doctor_entries;
use thala_domain::{
    ids::{ClaimId, JobId},
    job::JobRef,
    projection::{DoctorEntry, DoctorKind},
};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let state = Path::new(&args[0]);
    let count: usize = args[1].parse().unwrap();
    let repeat: usize = args[2].parse().unwrap();
    let entries: Vec<_> = (0..count)
        .map(|i| DoctorEntry {
            kind: DoctorKind::WorktreeChangedBeforeHarvest,
            job: (i % 2 == 0).then(|| JobRef {
                job: JobId::from(format!("j{i}")),
                attempt: 2,
            }),
            claim: (i % 3 == 0).then(|| ClaimId::from(format!("c{i}"))),
            detail: format!("{i} {}", "告警\n\"\\\0".repeat(repeat)),
        })
        .collect();
    let start = Instant::now();
    match write_doctor_entries(state, &entries) {
        Ok(()) => println!("ok {}", start.elapsed().as_nanos()),
        Err(err) => println!("err {:?} {:?} {}", err.kind(), err.raw_os_error(), err),
    }
}
