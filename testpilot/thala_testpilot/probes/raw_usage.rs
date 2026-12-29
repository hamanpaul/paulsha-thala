use std::path::Path;
use thala_domain::measurement::ControlSampleRecord;

fn sample(path: &Path) -> ControlSampleRecord {
    serde_json::from_slice(&std::fs::read(path.join("input")).unwrap()).unwrap()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap();
    let path = args.next().unwrap();
    let root = Path::new(&path);
    let repeats: usize = args.next().unwrap().parse().unwrap();
    match mode.as_str() {
        "check" => {
            for index in 0..repeats {
                let dir = root.join(index.to_string());
                let result = usage::verify_control_raw(&sample(&dir), &dir);
                println!("{}", serde_json::to_string(&result.err()).unwrap());
            }
        }
        "measure" => {
            let item = sample(root);
            let start = std::time::Instant::now();
            for _ in 0..repeats {
                usage::verify_control_raw(&item, root).unwrap();
            }
            println!("{}", start.elapsed().as_nanos());
        }
        _ => unreachable!(),
    }
}
