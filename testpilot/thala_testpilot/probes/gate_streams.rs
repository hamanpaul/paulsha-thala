fn main() {
    let mut count = 0;
    let mut seed = 201987654321u64;
    let mut draw = |max: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((seed >> 32) as usize) % max
    };
    let tokens: &[&[u8]] = &[
        b"-----BEGIN TEST KEY-----",
        b"---",
        b"----",
        b"-----",
        b"-----BEGIN ",
        b"-----END ",
        b"T9--",
        b"--\n",
        b"-----END TEST KEY-----",
        b"\r\n",
        b"----BEGIN A-----",
        b"-------END A------",
        b"test ordinary ... ok\n",
        b"test inside ... FAILED\n",
        b"",
        b"\xff\x80",
        b"PRIVATE KEY",
        b"TEST-KEY",
        b"A",
        b"\x00",
        b"------BEGIN ABC -----\n-----END ABC -----",
        b"AAAAAA",
        b"-----BEGIN A-----\n",
        b"------END A-----\n",
        b"----END A-----",
        b"----BEGIN B",
        b"-----BEGIN A----",
        b"-------\n",
        b"abc--",
        b"\t\x80",
        b"ord",
        b"\n",
    ];
    for i in 0..32768 {
        let mut before = a::PemStream::default();
        let mut after = b::PemStream::default();
        let mut log = vec![];
        if i % 3 == 0 {
            log.extend_from_slice(b"-----BEGIN A-----\n");
        }
        if i % 17 == 0 {
            log.extend_from_slice(&[b'-'; 1200]);
        }
        if i % 29 == 0 {
            log.extend_from_slice(&[b' '; 8192]);
        }
        for _ in 0..(8 + draw(35)) {
            log.extend_from_slice(tokens[draw(tokens.len())]);
        }
        log.extend_from_slice(b"-----END A-----\n-----END TEST KEY-----\nvisible\n");
        let mut j = 0;
        while j < log.len() {
            let k = log.len().min(j + 1 + draw(1 + i % 77));
            for chunk in [&log[j..k], b""] {
                assert_eq!(
                    before.observe(chunk),
                    after.observe(chunk),
                    "{}:{}..{}",
                    i,
                    j,
                    k
                );
                assert_eq!(before.current(), after.current(), "{}:{}..{}", i, j, k);
                count += 1;
            }
            j = k;
        }
    }
    println!("32768 {}", count);
}
