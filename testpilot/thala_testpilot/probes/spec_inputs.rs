use std::time::Instant;
use thala_domain::{
    claim::Claim,
    ids::ClaimId,
    measurement::validate_submit_m5,
    projection::{SubmitPlacementRecord, SubmitRecord},
};
fn run(record: &SubmitRecord, research: &Claim, n: usize, mode: u64, reps: usize, measure: bool) {
    let mut rows: Vec<_> = (0..n)
        .map(|i| Claim {
            id: ClaimId(format!("研究-input-{i:09}")),
            ..research.clone()
        })
        .collect();
    let mut placement = SubmitPlacementRecord {
        lane: None,
        spec_inputs: rows.iter().map(|c| c.id.clone()).collect(),
    };
    if n > 0 {
        match mode % 10 {
            0 => (),
            1 => rows.reverse(),
            2 => placement.spec_inputs.reverse(),
            3 => rows.rotate_left(n / 2),
            4 => {
                rows[n - 1].parent = Some(ClaimId::from("parent"));
            }
            5 => {
                rows[n / 2].closure = None;
                rows.reverse();
            }
            6 => {
                rows.pop();
            }
            7 => placement.spec_inputs[n / 2] = ClaimId::from("找不到"),
            8 | 9 => {
                rows.push(rows[n / 2].clone());
                rows[n].closure = None;
                if mode % 10 == 9 {
                    rows.swap(n, n / 2);
                }
            }
            _ => unreachable!(),
        }
        if mode >= 10 {
            let mut state = (mode / 10) * 123456789;
            for i in 1..n {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                placement.spec_inputs.swap(i, (state as usize) % (i + 1));
            }
            if mode & 1 == 0 {
                placement.spec_inputs.push(placement.spec_inputs[0].clone());
            }
        }
    }
    let start = Instant::now();
    let test = || {
        validate_submit_m5(
            std::hint::black_box(record),
            std::hint::black_box(&placement),
            None,
            None,
            0,
            None,
            0,
            std::hint::black_box(&rows),
        )
    };
    let result = test();
    for _ in 1..reps {
        assert_eq!(std::hint::black_box(test()), result);
    }
    if measure {
        println!(
            "{} {} {} {} {:?}",
            n,
            mode,
            reps,
            start.elapsed().as_nanos(),
            result
        );
    } else {
        println!("{n} {mode} {result:?}");
    }
}
fn main() {
    let (record, research): (SubmitRecord, Claim) =
        serde_json::from_slice(include_bytes!("spec_claims.json")).unwrap();
    let args: Vec<usize> = std::env::args()
        .skip(1)
        .map(|s| s.parse().unwrap())
        .collect();
    if args.is_empty() {
        for n in [
            0, 1, 2, 7, 8, 9, 16, 31, 32, 33, 34, 48, 63, 64, 65, 128, 257,
        ] {
            for m in 0..120 {
                run(&record, &research, n, m, 1, false);
            }
        }
    } else {
        run(&record, &research, args[0], args[1] as u64, args[2], true);
    }
}
