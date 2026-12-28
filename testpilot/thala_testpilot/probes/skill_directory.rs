use std::ffi::OsString;
use std::fs;
use std::hint::black_box;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let dir = Path::new("entries");
    assert!(!dir.exists());
    assert_eq!(
        baseline::paths(dir).unwrap_err().kind(),
        candidate::paths(dir).unwrap_err().kind()
    );
    fs::create_dir(dir).unwrap();
    let mut previous = 0;
    for (n, reps) in [(0, 800), (8, 420), (64, 150), (2048, 6), (16384, 1)] {
        for i in previous..n {
            let name = match i {
                1 => OsString::from_vec(vec![b'x', 255, 191]),
                3 => "e\u{301}".into(),
                4 => "é".into(),
                5 => ".complete".into(),
                6 => "SKILL.md".into(),
                _ => format!("item-{:08x}-{}", (i as u32).wrapping_mul(0x768d3219), i).into(),
            };
            fs::File::create_new(dir.join(name)).unwrap();
        }
        previous = n;
        let expected = baseline::paths(dir).unwrap();
        assert_eq!(expected.len(), n);
        assert_eq!(candidate::paths(dir).unwrap(), expected);
        for round in 0..=15 {
            for index in [round % 2, 1 - round % 2] {
                let read = [baseline::paths, candidate::paths][index];
                let start = Instant::now();
                for _ in 0..reps {
                    black_box(read(black_box(dir)).unwrap());
                }
                let ns = start.elapsed().as_nanos() / reps;
                if round != 0 {
                    println!("{index} {n} {round} {ns}");
                }
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
