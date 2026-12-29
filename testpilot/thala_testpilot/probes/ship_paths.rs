//! 核對 ship candidate 的繼承路徑與衝突區段，計時不含建立輸入。
use std::{hint::black_box, time::Instant};
use thala_domain::{
    candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage},
    decision::FinalApproval,
    ids::{CandidateId, ClaimId, CommitId, ShipCandidateId, TreeId, WorkDiffId},
    ship_candidate::{
        approval_applicability, resolution_within_hunks, ApprovalApplicability, ConflictHunk,
        DiffRegion, ResolutionDiff, ResolutionSurface,
    },
};

fn path(n: usize) -> (FinalApproval, Candidate, Vec<Candidate>) {
    let mut child = Candidate::new(
        ClaimId("claim".into()),
        CandidateIdentity::Git {
            tree: TreeId::from("tree"),
            base: CommitId::from("base"),
            work_diff: WorkDiffId::from("diff"),
        },
        1,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    let approval = FinalApproval {
        work_diff: WorkDiffId::from("diff"),
        spec_version: 1,
        source_candidate: child.id.clone(),
        ship_candidate_id: None,
    };
    let mut rows = Vec::with_capacity(n);
    for i in 0..n {
        let parent = child.id.clone();
        rows.push(child.clone());
        child.id = CandidateId(format!("child-{i:08}"));
        child.lineage = Lineage {
            parent: Some(parent.clone()),
            origin: CandidateOrigin::Resync {
                from: parent,
                new_base: CommitId::from("base"),
            },
        };
    }
    (approval, child, rows)
}

fn ranges(n: usize) -> (ResolutionDiff, Vec<ConflictHunk>) {
    let hunks: Vec<_> = (0..n as u32)
        .map(|i| ConflictHunk {
            file: format!("{}.rs", i % 23),
            start: i,
            end: i + 2,
        })
        .collect();
    let regions = hunks
        .iter()
        .rev()
        .map(|h| DiffRegion {
            file: h.file.clone(),
            start: h.start,
            end: h.end,
        })
        .collect();
    (ResolutionDiff { regions }, hunks)
}

fn verify() {
    let mut state = 19u64;
    let mut random = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as u32
    };
    let mut checked = 0;
    for n in [0, 1, 7, 8, 9, 16, 31, 32, 33, 64, 97, 256] {
        for case in 0..128 {
            let (mut diff, mut hunks) = ranges(n);
            for h in &mut hunks {
                h.file = format!("檔案{}.rs", random() % 7);
                h.start = random() % 35;
                h.end = if random() % 17 == 0 {
                    u32::MAX
                } else {
                    random() % 50
                };
            }
            // 讓查詢先經過足夠的有效區段，再驗證第一個不合格的區段。
            for r in &mut diff.regions {
                let h = &hunks[random() as usize % n];
                r.file.clone_from(&h.file);
                r.start = h.start;
                r.end = h.end;
            }
            for _ in 0..4 {
                diff.regions.push(DiffRegion {
                    file: format!("檔案{}.rs", random() % 9),
                    start: random() % 39,
                    end: random() % 60,
                });
            }
            let violation = diff.regions.iter().find(|r| {
                !hunks
                    .iter()
                    .any(|h| h.file == r.file && h.start <= r.start && h.end >= r.end)
            });
            let expected = violation.map_or(ResolutionSurface::WithinHunks, |r| {
                ResolutionSurface::OutsideHunks {
                    first_violation: r.clone(),
                }
            });
            assert_eq!(resolution_within_hunks(&diff, &hunks), expected);
            let (a, src, mut rows) = path(n);
            if n > 0 {
                rows.rotate_left(random() as usize % n);
                let i = random() as usize % n;
                let mut alias = rows[i].clone();
                match case % 6 {
                    0 => alias.lineage.parent = Some(src.id.clone()),
                    1 => alias.lineage.parent = None,
                    2 => {
                        alias.lineage.origin = CandidateOrigin::ConflictResolution {
                            from: src.id.clone(),
                            ship_candidate: ShipCandidateId("ship".into()),
                        }
                    }
                    3 => alias.lineage.origin = CandidateOrigin::Imported,
                    4 => alias.lineage.parent = Some(CandidateId("absent".into())),
                    _ => {
                        rows.remove(i);
                    }
                }
                if case % 6 != 5 {
                    rows.insert(random() as usize % (n + 1), alias);
                }
            }
            let result = approval_applicability(&a, &src, &rows, 1, Ok(()));
            match result {
                ApprovalApplicability::ReusableByLineage { via } => {
                    assert_eq!(via.len(), n);
                    for (i, id) in via.iter().rev().enumerate() {
                        assert_eq!(id.0, format!("child-{i:08}"));
                    }
                    println!("{n} {case} via {}", via.len());
                }
                other => println!("{n} {case} {other:?}"),
            }
            checked += 1;
        }
    }
    println!("checked={checked}");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(which) = args.next() else {
        return verify();
    };
    let n: usize = args.next().unwrap().parse().unwrap();
    let count: usize = args.next().unwrap().parse().unwrap();
    assert!(n > 0 && count > 0);
    let elapsed = match which.as_str() {
        "hunks" | "forward" | "repeated" | "shuffled" | "grouped" | "unique" => {
            let (mut diff, mut hunks) = ranges(n);
            match which.as_str() {
                "forward" => diff.regions.reverse(),
                "repeated" => {
                    let center = diff.regions[n / 2].clone();
                    diff.regions.fill(center);
                }
                "grouped" => hunks.sort_by(|left, right| left.file.cmp(&right.file)),
                "shuffled" | "unique" => {
                    if which == "unique" {
                        for (h, region) in hunks.iter_mut().zip(diff.regions.iter_mut().rev()) {
                            h.file = format!("檔案{}.rs", h.start);
                            region.file.clone_from(&h.file);
                        }
                    }
                    let mut state = 0x1593_11c9_u64;
                    for i in (1..n).rev() {
                        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                        diff.regions.swap(i, (state >> 32) as usize % (i + 1));
                    }
                }
                _ => {}
            }
            let start = Instant::now();
            for _ in 0..count {
                assert_eq!(
                    resolution_within_hunks(black_box(&diff), black_box(&hunks)),
                    ResolutionSurface::WithinHunks
                );
            }
            start.elapsed()
        }
        "lineage" => {
            let (a, src, rows) = path(n);
            let start = Instant::now();
            for _ in 0..count {
                let result = approval_applicability(&a, &src, black_box(&rows), 1, Ok(()));
                let ApprovalApplicability::ReusableByLineage { via } = result else {
                    panic!("繼承路徑不符")
                };
                assert_eq!(via.len(), n);
                assert_eq!(via[0], src.id);
                assert!(via[1..]
                    .iter()
                    .zip(rows[1..].iter().rev())
                    .all(|(id, c)| id == &c.id));
            }
            start.elapsed()
        }
        _ => panic!("未知的工作項目"),
    };
    println!("{n} {which} {count} {} ok", elapsed.as_nanos());
}
