use std::cmp::Ordering;

/// 保持相同鍵的輸入順序。先排列索引，避免排序過程反覆複製大型紀錄。
pub fn sort_by<T>(values: &mut [T], compare: impl Fn(&T, &T) -> Ordering) {
    let mut order = sorted_indices(values.len(), &|i, j| compare(&values[i], &values[j]));
    for start in 0..order.len() {
        let mut slot = start;
        while order[slot] != start {
            let next = order[slot];
            values.swap(slot, next);
            order[slot] = slot;
            slot = next;
        }
        order[slot] = slot;
    }
}

#[inline(never)]
fn sorted_indices(len: usize, compare: &dyn Fn(usize, usize) -> Ordering) -> Vec<usize> {
    if (1..len).all(|i| compare(i - 1, i) != Ordering::Greater) {
        return Vec::new();
    }
    let mut order: Vec<_> = (0..len).collect();
    order.sort_unstable_by(|&i, &j| compare(i, j).then(i.cmp(&j)));
    order
}

use std::hint::black_box;

fn check<const N: usize>(rows: &mut Vec<String>) {
    for shape in [0, 1, 2, 3, 4] {
        for len in [0, 1, 4, 16, 32, 64, 512, 4096] {
            let mut rand = 741577u64;
            let mut sample = Vec::new();
            for i in 0..len {
                rand = rand.wrapping_mul(6364136223846793005).wrapping_add(1);
                let key = match shape {
                    0 => i,
                    1 => (rand >> 32) as usize,
                    2 => (rand >> 32) as usize % 5,
                    3 => len - i,
                    _ => i ^ 1,
                };
                sample.push((key, i, [i as u8; N]));
            }
            let mut want = sample.clone();
            want.sort_by(|l, r| l.0.cmp(&r.0));
            let mut timings = [0u128, 0];
            let repeats = (30000 / (len + 1)).max(2);
            let mut work = sample.clone();
            for i in 0..(2 * repeats) {
                let which = i % 2;
                work.copy_from_slice(black_box(&sample));
                let start = cpu();
                if which == 0 {
                    black_box(&mut work).sort_by(|l, r| l.0.cmp(&r.0));
                } else {
                    sort_by(black_box(&mut work), |l, r| l.0.cmp(&r.0));
                }
                timings[which] += u128::from(cpu() - start);
                assert_eq!(work, want);
            }
            rows.push(format!("{N}-{shape}-{len} {} {}", timings[0], timings[1]));
        }
    }
}
fn main() {
    let mut rows = Vec::new();
    check::<0>(&mut rows);
    check::<32>(&mut rows);
    check::<512>(&mut rows);
    check::<2048>(&mut rows);
    println!("{}", rows.len());
    for line in rows {
        println!("{line}");
    }
}
