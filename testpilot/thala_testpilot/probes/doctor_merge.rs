use std::{collections::BTreeSet, hint::black_box, time::Instant};
use thala_domain::job::JobRef;
use thala_domain::projection::{DoctorEntry, DoctorKind};
fn main() {
    println!("6");
    for (n, before) in [
        (0, 2),
        (8, 0),
        (50, 10),
        (2048, 2),
        (8192, 3),
        (16384, 2048),
    ] {
        let make = |i: usize| DoctorEntry {
            kind: DoctorKind::UnexpectedEgress,
            claim: Some("claim".into()),
            job: Some(JobRef {
                job: format!("job-{i}").into(),
                attempt: 1,
            }),
            detail: format!("error: egress_suspect {i}"),
        };
        let derived: Vec<_> = (0..n).map(make).collect();
        let initial: Vec<_> = (0..before).rev().map(make).collect();
        let mut expected = None;
        let mut samples = [vec![], vec![]];
        let repeat = if n < 51 { 5000 } else { 8 };
        for r in 0..repeat {
            for k in [r % 2, 1 - r % 2] {
                let mut entries = black_box(initial.clone());
                let input = black_box(derived.clone());
                let start = Instant::now();
                if k == 0 {
                    for entry in input {
                        if !entries.contains(&entry) {
                            entries.push(entry);
                        }
                    }
                } else {
                    merge_store_doctor_entries(&mut entries, input);
                }
                black_box(&entries);
                samples[k].push(start.elapsed().as_nanos());
                assert_eq!(expected.get_or_insert_with(|| entries.clone()), &entries);
            }
        }
        for sample in &mut samples {
            sample.sort_unstable();
        }
        assert_eq!(expected.unwrap().len(), n.max(before));
        println!(
            "derived-{n}-prior-{before} {} {}",
            samples[0][repeat / 2],
            samples[1][repeat / 2]
        );
    }
}
