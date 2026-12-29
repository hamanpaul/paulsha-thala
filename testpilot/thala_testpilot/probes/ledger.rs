use std::{hint::black_box, time::Instant};
use thala_domain::{budget::*, ids::*, job::JobRef};
fn budget() -> Budget {
    Budget::new(
        BudgetId::from("account"),
        BudgetScope::Claim,
        BudgetOwner::Claim(ClaimId::from("claim")),
        Units(5_000_000),
    )
    .unwrap()
}
fn entry(i: usize) -> LedgerEntry {
    let n = i / 6;
    let m = i % 6;
    let kind = [
        LedgerKind::Estimate,
        LedgerKind::Reserve,
        LedgerKind::Bind,
        LedgerKind::Usage,
        LedgerKind::Settle,
        LedgerKind::Release,
    ][m];
    LedgerEntry {
        id: LedgerEntryId::from(format!("entry-{i:08}")),
        budget: BudgetId::from("account"),
        reservation: ReservationId::from(format!("reservation-{n:08}")),
        kind,
        amount: Units([5, 5, 5, 3, 3, 2][m]),
        job: (2..=4).contains(&m).then(|| JobRef {
            job: JobId::from(format!("j-{n:016}")),
            attempt: 1,
        }),
        settlement_key: (m == 4).then(|| SettlementKey::new(format!("job:{n}:terminal"))),
        seq: Seq(i as u64 + 1),
    }
}
fn randomized_ledger() {
    let mut seed = 1729u64;
    let mut r = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed ^ (seed >> 19)
    };
    for i in 0..16000usize {
        let mut b = budget();
        b.limit = Units(match i % 3 {
            0 => u64::MAX,
            1 => r() % 200,
            _ => 0,
        });
        let sz = (r() % 65) as usize;
        let mut history: Vec<_> = (0..sz).map(entry).collect();
        let mut next = entry(sz);
        for slot in history.iter_mut().chain([&mut next]) {
            if r() % 4 == 0 {
                slot.seq = Seq(r() % 17)
            }
            if r() % 8 == 0 {
                slot.amount = Units([0, 5, 90, u64::MAX, 1][r() as usize % 5]);
            }
            if r() % 12 == 0 {
                slot.kind = [
                    LedgerKind::Hold,
                    LedgerKind::HoldSettle,
                    LedgerKind::HoldRelease,
                ][r() as usize % 3];
            }
            if r() % 10 == 0 {
                slot.budget = BudgetId::from("other")
            }
            if r() % 10 == 0 {
                slot.reservation = ReservationId::from("same")
            }
            if r() % 10 == 0 {
                slot.job = None
            }
            if r() % 10 == 0 {
                slot.settlement_key = Some(SettlementKey::new("duplicate"))
            }
        }
        if i % 4 == 3 {
            history.reverse()
        }
        println!(
            "{:?} {:?}",
            balance(&b, &history),
            ledger_apply(&b, &history, &next)
        );
    }
}
fn randomized_hold() {
    let mut seed = 9154782u64;
    let mut r = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed ^ (seed >> 18)
    };
    let a = ClaimId::from("a");
    let b = ClaimId::from("b");
    let hold = hold_reservation_id(&a);
    for i in 0usize..32768 {
        let mut budget = budget();
        budget.limit = Units([0, 7, u64::MAX, 100][i % 4]);
        let mut parent = Vec::new();
        let mut subtree = Vec::new();
        for j in 0..(r() as usize % 11) {
            let mut e = entry(j);
            e.seq = Seq(r() % 5);
            if r() % 3 != 0 {
                e.reservation = hold.clone();
            }
            e.kind = match r() % 8 {
                0 => LedgerKind::HoldSettle,
                1 => LedgerKind::HoldRelease,
                2..=5 => LedgerKind::Hold,
                _ => e.kind,
            };
            e.job = None;
            if e.kind == LedgerKind::HoldSettle {
                e.settlement_key = Some(hold_settlement_key(&a))
            }
            if r() % 30 == 0 {
                e.budget = BudgetId::from("other")
            }
            e.amount = Units([0, u64::MAX, 1, 7, 19, r() % 27][(r() % 6) as usize]);
            parent.push(e)
        }
        for j in 0..(r() as usize % 9) {
            let mut part = vec![entry(6 * j + 4), entry(6 * j + 5)];
            if r() % 5 == 0 {
                part.pop();
            }
            if r() % 4 == 0 {
                part[0].budget = BudgetId::from("other")
            }
            if r() % 7 == 0 {
                part[0].amount = Units(u64::MAX)
            }
            if r() % 3 == 0 {
                for e in &mut part {
                    e.seq = Seq(1)
                }
            }
            if r() % 3 == 0 {
                part.reverse()
            }
            subtree.extend(part);
        }
        let claims = vec![(a.clone(), r() % 13 != 0), (b.clone(), r() % 9 != 0)];
        let offset = (r() % 13 == 0) as usize;
        let answer = hold_settlement_for(
            &hold,
            &parent,
            &claims[offset..],
            std::slice::from_ref(&budget),
            &subtree,
        );
        let mut next = entry(0);
        next.reservation = hold.clone();
        next.kind = [
            LedgerKind::Hold,
            LedgerKind::HoldSettle,
            LedgerKind::HoldRelease,
        ][i % 3];
        if next.kind == LedgerKind::HoldSettle {
            next.settlement_key = Some(hold_settlement_key(&a))
        }
        next.seq = Seq(r() % 6);
        next.amount = Units(r() % 5);
        println!(
            "{:?} {:?} {:?}",
            answer,
            ledger_apply(&budget, &parent, &next),
            balance(&budget, &parent)
        )
    }
}

fn main() {
    let a: Vec<_> = std::env::args().collect();
    let mode = &*a[1];
    if mode == "diff" {
        return randomized_ledger();
    }
    if mode == "hold" {
        return randomized_hold();
    }
    let jobs: usize = a[2].parse().unwrap();
    let repeats: usize = a[3].parse().unwrap();
    let b = budget();
    let count = 6 * jobs;
    let mut history: Vec<_> = (0..=count).map(entry).collect();
    let next = entry(count + 1);
    match mode {
        "reverse" => history.reverse(),
        "mixed" => {
            for (i, x) in history.iter_mut().enumerate() {
                if i / 6 % 3 != 0 && i < count {
                    x.budget = BudgetId::from("other")
                }
            }
        }
        "tie" => {
            for x in history.iter_mut() {
                x.seq = Seq(1)
            }
        }
        "sorted" | "balance" => {}
        _ => panic!(),
    }
    let expected = balance(&b, &history);
    let decision = ledger_apply(&b, &history, &next);
    assert!(decision.is_ok());
    let start = Instant::now();
    for _ in 0..repeats {
        if mode == "balance" {
            assert_eq!(balance(black_box(&b), black_box(&history)), expected)
        } else {
            assert_eq!(
                ledger_apply(black_box(&b), black_box(&history), black_box(&next)),
                decision
            )
        }
    }
    println!("{mode} {jobs} {repeats} {:?} {decision:?}", expected);
    eprintln!("{}", start.elapsed().as_nanos());
}
