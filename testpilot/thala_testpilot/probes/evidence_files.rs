use sha2::{Digest as _, Sha256};
use std::io::Read;
use thala_domain::digest::Digest;
struct Parts<'a> {
    bytes: &'a [u8],
    pos: usize,
    len: usize,
}
impl Read for Parts<'_> {
    fn read(&mut self, dest: &mut [u8]) -> std::io::Result<usize> {
        if self.pos == 1 {
            self.pos += 1;
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        self.pos += 1;
        let n = dest.len().min(self.len).min(self.bytes.len());
        dest[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}
fn compare() {
    let mut state = 19u64;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 31) as usize
    };
    let markers: [&[u8]; 22] = [
        b"SK-ant-",
        b"sk-Proj-",
        b"SK-x123_a_bcdefg0123",
        b"SK-ab13_abc-defg012",
        b"bEaReR",
        b"ghp_",
        b"GiThUb_PaT_",
        b"-----BEgin",
        concat!("/ho", "ME/a").as_bytes(),
        concat!("/us", "eRs/b").as_bytes(),
        br"c:\USers\z",
        br"C:\\UsERs\\Z",
        br"F:\\Users/Z",
        br"d:/USERS\.",
        br"d:\\users\\\",
        br"d:\\\Users\\a",
        br"d//users/x",
        concat!("relative/ho", "me/u").as_bytes(),
        concat!("relative/us", "ers/h").as_bytes(),
        b"ggithub_pat_ghp_",
        b"bearer_BEARER",
        concat!("/us", "ers/us", "ers/.").as_bytes(),
    ];
    let mut hits = [0; 8];
    let mut positive = 0;
    let mut count = 0;
    let mut total = 0;
    let mut check = |bytes: &[u8], step: usize| {
        let want = old::secret_scan(bytes);
        let actual = new::secret_scan(bytes);
        assert_eq!(want, actual, "slice {count}");
        let (hash, codes) = new::scan_file(Parts {
            bytes,
            pos: 0,
            len: step,
        })
        .unwrap();
        assert_eq!(want, codes, "stream {count} step={step}");
        assert_eq!(hash, sha256_hex(bytes));
        if !want.is_empty() {
            positive += 1
        }
        for key in want {
            hits[key[1..].parse::<usize>().unwrap() - 1] += 1;
        }
        count += 1;
        total += bytes.len();
    };
    for i in 0..64000 {
        let n = next() % 356;
        let mut bytes: Vec<u8> = (0..n).map(|_| (next() & 255) as u8).collect();
        for _ in 0..(next() % 5) {
            let p = next() % (bytes.len() + 1);
            let marker = markers[next() % markers.len()];
            let end = if next() % 3 == 0 {
                next() % marker.len()
            } else {
                marker.len()
            };
            bytes.splice(p..p, marker[..end].iter().copied());
        }
        check(&bytes, 1 + next() % 113);
        if i < 256 {
            check(&[i as u8], 1)
        }
    }
    for piece in markers {
        for i in 0..=30 {
            let mut bytes = vec![0xff; 32768 - i];
            bytes.extend_from_slice(piece);
            bytes.push(b' ');
            check(&bytes, 32768)
        }
    }
    assert!(total > 0 && positive > 0 && hits.iter().all(|n| *n > 0));
    println!("{count}");
}
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() == 1 {
        return compare();
    }
    let rounds = args[3].parse::<usize>().unwrap();
    let mut result = None;
    let start = std::time::Instant::now();
    for _ in 0..rounds {
        result = Some(if args[1] == "old" {
            original(&args[2])
        } else {
            new::scan_file(std::fs::File::open(&args[2]).unwrap()).unwrap()
        });
        std::hint::black_box(&result);
    }
    println!(
        "{} {:?}",
        start.elapsed().as_nanos() / rounds as u128,
        result.unwrap()
    );
}
