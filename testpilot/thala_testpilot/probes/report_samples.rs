use std::time::Instant;
fn main() {
    let mut args = std::env::args_os().skip(1);
    let n: usize = args.next().unwrap().to_str().unwrap().parse().unwrap();
    let mut total = 0u128;
    for item in args {
        for i in 0..n {
            let start = Instant::now();
            let text = appendix::render(std::path::Path::new(&item));
            total += start.elapsed().as_nanos();
            if i == 0 {
                println!("{}", serde_json::to_string(&text).unwrap());
            }
        }
    }
    eprintln!("{total}");
}
