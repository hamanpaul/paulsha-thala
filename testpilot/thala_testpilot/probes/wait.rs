use std::time::{Duration, Instant};
use thala_daemon::{agents::CommandRunPort, deployment::inventory::getent_lookup};
fn main() {
    let mut it = std::env::args().skip(1);
    let mode = it.next().unwrap();
    let n: usize = it.next().unwrap().parse().unwrap();
    let mut summary = 0;
    let t = Instant::now();
    for i in 0..n {
        match &*mode {
            "nss" => {
                let found = (i / 2) % 2 == 0;
                let db = if i % 2 == 0 { "passwd" } else { "group" };
                let val = getent_lookup(
                    db,
                    if found { 0 } else { 499994 },
                    Instant::now() + Duration::from_secs(4),
                )
                .unwrap();
                if found {
                    let v = val.unwrap();
                    assert!(v.starts_with("root:"));
                    summary += v.len()
                } else {
                    assert_eq!(val, None);
                }
            }
            "true" | "shell" | "sleep" | "pipe" => {
                let (cmd, argv) = match &*mode {
                    "true" => ("/bin/true", vec![]),
                    "shell" => (
                        "/bin/sh",
                        vec![
                            "-c".to_string(),
                            "printf a; printf b >&2; exit 13".to_string(),
                        ],
                    ),
                    "sleep" => (
                        "/bin/sh",
                        vec![
                            "-c".to_string(),
                            "exec 1>&- 2>&-; /bin/sleep .014; exit 3".to_owned(),
                        ],
                    ),
                    "pipe" => (
                        "/usr/bin/head",
                        vec![
                            "-c".to_owned(),
                            "2097152".to_owned(),
                            "/dev/zero".to_owned(),
                        ],
                    ),
                    _ => unreachable!(),
                };
                let out = ().run(cmd, &argv, &Default::default(), 4);
                assert!(!out.not_found);
                assert_eq!(
                    out.exit_code,
                    Some(match &*mode {
                        "shell" => 13,
                        "sleep" => 3,
                        _ => 0,
                    })
                );
                if mode == "pipe" {
                    assert_eq!(out.stdout.len(), 2097152);
                    assert!(out.stdout.iter().all(|v| *v == 0));
                } else {
                    assert_eq!(
                        out.stdout,
                        if mode == "shell" { &b"a"[..] } else { &[][..] }
                    );
                }
                assert_eq!(
                    out.stderr,
                    if mode == "shell" { &b"b"[..] } else { &[][..] }
                );
                summary += out.stdout.len() + out.stderr.len();
            }
            _ => unreachable!(),
        }
    }
    println!("{mode} {n} {summary} {}", t.elapsed().as_nanos());
}
