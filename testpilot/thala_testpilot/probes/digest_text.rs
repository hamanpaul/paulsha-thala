use std::{hint::black_box, time::Instant};
use thala_domain::digest::Digest;

// 由 serde_json 實際回傳的值或欄位錯誤做逐例比對，包含跳脫序列。
fn check(source: &str) {
    match serde_json::from_str::<Digest>(source) {
        Ok(d) => println!("{:?} {}", d.0, serde_json::to_string(&d).unwrap()),
        Err(e) => println!("{:?} {} {} {}", e.classify(), e.line(), e.column(), e),
    }
}

fn check_text() {
    for i in 0..64 {
        let mut digits = [b'0'; 64];
        for b in 0..=127 {
            digits[i] = b;
            let text = std::str::from_utf8(&digits).unwrap();
            check(&serde_json::to_string(text).unwrap());
        }
        for c in ["é", "花", "🍵", "ab", "", "Z"] {
            let mut text = "0".repeat(64);
            text.replace_range(i..i + 1, c);
            check(&serde_json::to_string(&text).unwrap());
        }
        for sub in [r"\u0066", r"\u0046", r"\uD800", r"\uDC00"] {
            let mut text = "a".repeat(64);
            text.replace_range(i..i + 1, sub);
            check(&format!("\"{text}\""));
        }
    }
}

fn main() {
    let Some(mode) = std::env::args().nth(1) else {
        return check_text();
    };
    let digits = (0..1024)
        .map(|i| {
            let d = Digest(std::array::from_fn(|j| ((i * 43 + j * 197) % 256) as u8));
            let mut text = serde_json::to_string(&d).unwrap();
            match mode.as_str() {
                "first" => text.replace_range(1..2, "G"),
                "last" => text.replace_range(64..65, "A"),
                "escaped" => text.replace_range(32..33, r"\u0062"),
                "read" | "write" => {}
                _ => panic!("未知的量測模式"),
            }
            (d, text)
        })
        .collect::<Vec<_>>();
    let start = Instant::now();
    let before = cpu();
    let mut total = 0u64;
    for _ in 0..256 {
        if mode == "write" {
            for (value, _) in &digits {
                let s = serde_json::to_string(black_box(value)).unwrap();
                total += u64::from(black_box(s.as_bytes())[2]);
            }
        } else {
            for (_, text) in &digits {
                match serde_json::from_str::<Digest>(black_box(text)) {
                    Ok(value) => total += u64::from(black_box(value).0[0]),
                    Err(e) => total += black_box(e).column() as u64,
                }
            }
        }
    }
    let duration = cpu() - before;
    eprintln!("{} {duration}", start.elapsed().as_nanos());
    println!("{total}");
}
