use sha2::{Digest as _, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
#[derive(Debug, PartialEq)]
struct PreservedFileRecord {
    path: String,
    sha256: String,
    bytes: u64,
}
fn main() {
    let arg = std::env::args().collect::<Vec<_>>();
    if arg.len() == 1 {
        let dir = Path::new("check");
        fs::create_dir(dir).unwrap();
        let f = dir.join("handoff-marker.json");
        assert!(!f.exists());
        let mut rounds = 0;
        let a = |path: &Path| old::preserved_file(path);
        let b = |path: &Path| new::preserved_file(path);
        assert_eq!(a(&f), b(&f));
        assert_eq!(a(dir), b(dir));
        for n in (0..228).chain([
            1023, 1024, 2048, 4095, 4096, 4097, 8191, 8192, 8193, 16383, 16384, 16385, 65536,
            65537, 133000, 4194305,
        ]) {
            let bytes = (0..n).map(|i| (i * 13 % 251) as u8).collect::<Vec<_>>();
            std::fs::write(&f, &bytes).unwrap();
            assert_eq!(a(&f), b(&f));
            let new = b(&f).unwrap();
            assert_eq!(new.bytes, n as u64);
            assert_eq!(old::read_regular_file(&f).unwrap(), bytes);
            assert_eq!(new::read_regular_file(&f).unwrap(), bytes);
            let streamed = new::open_regular_file(&f).and_then(file_sha256).unwrap();
            assert_eq!(new.sha256, streamed.0);
            assert_eq!(new.bytes, streamed.1);
            rounds += 1;
        }
        std::fs::remove_file(&f).unwrap();
        let link = dir.join("probe-link");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        for path in [dir, &f, &link] {
            assert_eq!(
                old::read_regular_file(path).unwrap_err().to_string(),
                new::open_regular_file(path).unwrap_err().to_string()
            );
        }
        std::fs::remove_file(&link).unwrap();
        println!("{rounds}");
        return;
    }
    let path = Path::new(&arg[2]);
    let rounds = arg[3].parse::<usize>().unwrap();
    let mut result = None;
    let now = std::time::Instant::now();
    for _ in 0..rounds {
        let p = if arg[1] == "old" {
            old::preserved_file(path)
        } else {
            new::preserved_file(path)
        }
        .unwrap();
        result = Some(std::hint::black_box((p.sha256, p.bytes)));
    }
    println!(
        "{} {:?}",
        now.elapsed().as_nanos() / rounds as u128,
        result.unwrap()
    );
}
