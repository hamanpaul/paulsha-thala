use sha2::{Digest as _, Sha256};
use std::hint::black_box;
use thala_domain::intervention::{OperatorActionRecord, OpsChainReceipt, WitnessVerdict};
fn setup(
    n: usize,
    m: usize,
    mut seed: u64,
    k: usize,
) -> (
    Vec<OperatorActionRecord>,
    Vec<OpsChainReceipt>,
    Vec<String>,
    Vec<IdleOp>,
) {
    let mut rand = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 26
    };
    let mut actions = Vec::new();
    let mut receipts = Vec::new();
    let mut auto = Vec::new();
    let mut idle = Vec::new();
    for i in 0..n {
        let id = if k == 0 {
            rand() % ((n / 2 + 1) as u64)
        } else {
            i as u64
        };
        let id = format!("operation-{id:06}");
        let mut cmd = if k == 0 && rand() % 2 == 0 {
            format!("x\"\x7f{}\n二{}🦀", rand() % 30, rand() % 100)
        } else {
            "exec submit".into()
        };
        if k == 0 && rand() % 3 == 0 {
            cmd.push_str(&"\\".repeat((rand() % 23) as usize));
        }
        let mut a = exit_action(&id, i as u64, &cmd, None);
        if k == 0 {
            a.flag_names.push(format!("x{}y", rand()));
            a.declared_purpose = Some(format!("{}\t{}", rand(), rand()));
        }
        a.hash = old::ops_action_hash(&a).unwrap();
        assert_eq!(a.hash, new::ops_action_hash(&a).unwrap());
        actions.push(a);
        auto.push(id.clone());
        idle.push(IdleOp {
            op_id: id,
            reason: if rand() % 2 == 0 { "a" } else { "b" },
        });
    }
    for j in 0..m {
        let i = if k == 0 {
            rand() as usize % (n + 1)
        } else if k == 2 {
            n
        } else {
            n - 1 - j % n
        };
        let r = match actions.get(i) {
            Some(a) if k != 0 || rand() % 4 != 0 => {
                exit_receipt(&a.op_id, &a.hash, if k == 0 { rand() % 13 } else { 20 })
            }
            _ => exit_receipt(&format!("missing-{j}"), "bad", 10),
        };
        receipts.push(r);
    }
    if k == 0 {
        for a in &mut actions {
            if rand() % 5 == 0 {
                a.command.push('~');
            }
        }
    }
    (actions, receipts, auto, idle)
}
fn main() {
    for i in 0..4096 {
        let (a, r, o, idle) = setup(i * 17 % 57, i * 19 % 71, 31 + i as u64, 0);
        let start = if i % 5 == 0 {
            None
        } else {
            Some((i % 14) as u64)
        };
        assert_eq!(
            old::receipt_verdicts_in_window(&a, &r, start),
            new::receipt_verdicts_in_window(&a, &r, start),
            "case {i}"
        );
        assert_eq!(
            old::render_ops_text(&o, &idle),
            new::render_ops_text(&o, &idle)
        );
    }
    println!("4096");
    for (n, k, rounds, repeat) in [
        (4, 1, 9, 100),
        (16, 1, 9, 30),
        (256, 1, 7, 10),
        (1024, 1, 7, 3),
        (4096, 1, 7, 1),
        (4096, 2, 7, 1),
        (16384, 2, 3, 1),
        (8192, 3, 9, 1),
    ] {
        let (a, r, o, idle) = setup(n, n, 131, k);
        let mut data = [vec![], vec![]];
        assert_eq!(
            old::receipt_verdicts_in_window(&a, &r, None),
            new::receipt_verdicts_in_window(&a, &r, None)
        );
        for i in 0..rounds {
            for v in [i % 2, 1 - i % 2] {
                let func = if v == 0 {
                    old::receipt_verdicts_in_window
                } else {
                    new::receipt_verdicts_in_window
                };
                let text = if v == 0 {
                    old::render_ops_text
                } else {
                    new::render_ops_text
                };
                let start = cpu();
                for _ in 0..repeat {
                    if k == 3 {
                        black_box(text(&o, &idle));
                    } else {
                        black_box(func(&a, &r, None));
                    }
                }
                data[v].push((cpu() - start) / repeat);
            }
        }
        for d in &mut data {
            d.sort_unstable();
        }
        let (a, b) = (data[0][rounds / 2], data[1][rounds / 2]);
        println!("receipts-{n}-{k} {a} {b}");
    }
}
