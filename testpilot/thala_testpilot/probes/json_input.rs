use serde::de::DeserializeOwned;
use std::{fmt::Debug, hint::black_box};
use thala_domain::{decision::DecisionKind, digest::Digest, plan::Plan, workflow::Workflow};
fn compare<T: DeserializeOwned + Debug>(src: &str) {
    let old = serde_json::from_str::<T>(src);
    let new = serde_json::from_slice::<T>(src.as_bytes());
    assert_eq!(format!("{old:?}"), format!("{new:?}"), "input {src:?}");
    if let (Err(a), Err(b)) = (old, new) {
        assert_eq!(
            (a.to_string(), a.line(), a.column(), a.classify()),
            (b.to_string(), b.line(), b.column(), b.classify())
        );
    }
}
fn fuzz<T: DeserializeOwned + Debug>(src: &str, n: usize) -> usize {
    let part = [
        r#"\uD800"#,
        r#"\udc00"#,
        r#"\uD83C\uDF31"#,
        "文",
        "🌱",
        "\0",
        "\r",
        "\n",
        " ",
        r#"\""#,
        "\\",
        "\"",
        "",
        r#"\u0"#,
        "1E500",
        "{}",
        "true",
        "[]",
        "null",
        "/",
        "%",
        "𐀀",
        "\u{10ffff}",
        "\t",
    ];
    let mut state = 17u64;
    let mut pick = |m: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as usize % m
    };
    let pos = src
        .char_indices()
        .map(|(i, _)| i)
        .chain([src.len()])
        .collect::<Vec<_>>();
    for _ in 0..n {
        let i = pick(pos.len());
        let j = i + pick(pos.len() - i);
        let mut s = src[..pos[i]].to_string();
        for _ in 0..pick(6) {
            s.push_str(part[pick(part.len())]);
        }
        if pick(3) < 2 {
            s.push_str(&src[pos[j]..])
        }
        compare::<T>(&s);
    }
    n
}
fn paired<T: DeserializeOwned + Debug>(name: &str, src: &str, n: usize) {
    let mut times = [vec![], vec![]];
    for i in 0..10 {
        for mode in [i % 2, 1 - i % 2] {
            let start = cpu();
            for _ in 0..n {
                let val = if mode == 0 {
                    serde_json::from_str::<T>(black_box(src))
                } else {
                    serde_json::from_slice::<T>(black_box(src.as_bytes()))
                };
                black_box(val.unwrap());
            }
            if i > 0 {
                times[mode].push(cpu() - start);
            }
        }
    }
    for v in &mut times {
        v.sort()
    }
    println!("{name} {} {}", times[0][4], times[1][4]);
}
fn main() {
    let (p, w) = (PLAN, WORKFLOW);
    let d = format!("\"{}\"", "dc".repeat(32));
    let v = r#"{"簡單":"a","跳脫":"\uD83C\uDF31","數字":1,"array":[null,true,false,{}]}"#;
    let checks = fuzz::<Workflow>(w, 8192)
        + fuzz::<Plan>(p, 8192)
        + fuzz::<DecisionKind>(r#"{"reject":{"reason":"重審"}}"#, 16384)
        + fuzz::<Digest>(&d, 16384)
        + fuzz::<serde_json::Value>(v, 65536)
        + fuzz::<Vec<Option<String>>>(r#"["a","",null,"\\","文"]"#, 4096);
    println!("{checks}");
    paired::<Plan>("Plan", &p, 1000);
    paired::<Workflow>("Workflow", &w, 4000);
    paired::<Digest>("Digest", &d, 200000);
    paired::<serde_json::Value>("Value", v, 32768);
}
