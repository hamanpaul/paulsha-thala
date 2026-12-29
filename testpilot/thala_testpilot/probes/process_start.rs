use std::time::Instant;
use thala_daemon::platform::unix::process_start_time;
fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let pid = std::process::id();
    let expected = process_start_time(pid).unwrap();
    let start = Instant::now();
    for _ in 0..n {
        assert_eq!(process_start_time(pid).unwrap(), expected);
    }
    println!("{} {}", n, start.elapsed().as_nanos());
}
