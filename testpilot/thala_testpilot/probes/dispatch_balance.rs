// 只提供派工餘額會讀的欄位，參考計算先按原順序過濾帳本。
fn original_entries<'a>(facts: &'a ClaimFacts, stage: &StageId) -> Cow<'a, [LedgerEntry]> {
    let current_stage_reservations = facts
        .jobs
        .iter()
        .filter(|job| {
            job.claim == facts.claim.id
                && job.current
                && job.state == JobState::Ready
                && &job.stage == stage
        })
        .map(|job| &job.reservation)
        .collect::<BTreeSet<_>>();
    if current_stage_reservations.is_empty() {
        return Cow::Borrowed(&facts.ledger);
    }
    Cow::Owned(
        facts
            .ledger
            .iter()
            .filter(|entry| !current_stage_reservations.contains(&entry.reservation))
            .cloned()
            .collect(),
    )
}
use std::{borrow::Cow, collections::BTreeSet, hint::black_box};
use thala_domain::{
    budget::*,
    ids::*,
    job::{JobRef, JobState},
};
struct Claim {
    id: ClaimId,
}
struct Job {
    claim: ClaimId,
    current: bool,
    stage: StageId,
    reservation: ReservationId,
    state: JobState,
}
struct ClaimFacts {
    claim: Claim,
    jobs: Vec<Job>,
    ledger: Vec<LedgerEntry>,
}
fn original(f: &ClaimFacts, s: &StageId, b: &Budget) -> Balance {
    balance(b, &original_entries(f, s))
}
fn gen(mut seed: u64, j: usize, n: usize, random: bool) -> (ClaimFacts, StageId, Budget) {
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 24
    };
    let claim = Claim {
        id: ClaimId::from("alpha"),
    };
    let s = StageId::from("review");
    let b = Budget::new(
        BudgetId::from("budget-1"),
        BudgetScope::Claim,
        BudgetOwner::Claim(claim.id.clone()),
        Units(100000000),
    )
    .unwrap();
    let make_res = |id: u64| ReservationId::from(format!("reservation-{id:05}"));
    let jobs = (0..j)
        .map(|i| Job {
            claim: if random && next() % 7 == 0 {
                ClaimId::from("beta")
            } else {
                claim.id.clone()
            },
            current: !random || next() % 4 != 0,
            stage: if random && next() % 5 == 0 {
                StageId::from("build")
            } else {
                s.clone()
            },
            reservation: make_res(if random { next() % 16 } else { i as u64 }),
            state: JobState::Ready,
        })
        .collect();
    let kinds = [
        LedgerKind::Estimate,
        LedgerKind::Reserve,
        LedgerKind::Bind,
        LedgerKind::Settle,
        LedgerKind::Usage,
        LedgerKind::Release,
        LedgerKind::Hold,
        LedgerKind::HoldSettle,
        LedgerKind::HoldRelease,
    ];
    let ledger = (0..n)
        .map(|i| LedgerEntry {
            id: LedgerEntryId::from(format!("entry-{i}")),
            budget: if random && next() % 6 == 0 {
                BudgetId::from("unrelated")
            } else {
                b.id.clone()
            },
            reservation: make_res(next() % if random { 32 } else { 4096 }),
            kind: kinds[if random { next() as usize % 9 } else { i % 9 }],
            amount: Units(if random && next() % 5 == 0 {
                u64::MAX
            } else {
                next() % 6
            }),
            job: Some(JobRef {
                job: JobId::from(format!("dispatch-{i}")),
                attempt: 1,
            }),
            settlement_key: None,
            seq: Seq(if random { next() % 32 } else { i as u64 }),
        })
        .collect();
    (
        ClaimFacts {
            claim,
            jobs,
            ledger,
        },
        s,
        b,
    )
}
fn main() {
    type Action = fn(&ClaimFacts, &StageId, &Budget) -> Balance;
    let steps: [Action; 2] = [original, stage_dispatch_balance];
    for seed in 0..8192 {
        let (f, s, b) = gen(seed, (seed % 25) as usize, (seed % 107) as usize, true);
        assert_eq!(
            original(&f, &s, &b),
            stage_dispatch_balance(&f, &s, &b),
            "seed={seed}"
        );
    }
    println!("8192");
    for (n, j, rounds, r) in [
        (0, 0, 10000, false),
        (32, 0, 2000, false),
        (32, 1, 2000, false),
        (12000, 0, 12, false),
        (12000, 1, 12, false),
        (12000, 128, 12, false),
        (12000, 1024, 12, false),
        (12000, 64, 12, true),
    ] {
        let (f, s, b) = gen(5, j, n, r);
        assert_eq!(original(&f, &s, &b), stage_dispatch_balance(&f, &s, &b));
        let mut times = [vec![], vec![]];
        for k in 0..7 {
            for i in [k % 2, 1 - k % 2] {
                let t = cpu();
                for _ in 0..rounds {
                    black_box(steps[i](black_box(&f), black_box(&s), black_box(&b)));
                }
                times[i].push((cpu() - t) / rounds);
            }
        }
        for v in &mut times {
            v.sort_unstable();
        }
        println!(
            "entries-{n}-jobs-{j}-mixed-{r} {} {}",
            times[0][3], times[1][3]
        );
    }
}
