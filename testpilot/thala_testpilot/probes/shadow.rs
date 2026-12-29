// 與 m5_shadow 的 Fixture 在同一個暫存編譯單元，沿用所有寫入與設定流程。
fn main() {
    let mut args = std::env::args().skip(1);
    let count: usize = args.next().unwrap().parse().unwrap();
    let size: usize = args.next().unwrap().parse().unwrap();
    let sample = Fixture::new();
    let text = "1".repeat(size);
    let mut last = 0;
    for index in 0..count {
        let input = sample.input(index, json!({"text":text, "index":index}));
        last = input.recorded_seq.0;
    }
    let mut bounds = vec![last];
    for index in 0..4 {
        let input = sample.input(
            count + index,
            json!({"a":"甲乙","nested":[null,true,["data","value"]]}),
        );
        let (call, result) = sample.answer(&input.id, index, json!({"ok":true,"score":index}));
        bounds.extend([input.recorded_seq.0, call.0, result.0]);
    }
    bounds.push(u64::MAX);
    let root = sample.root.keep();
    println!("{}", json!({"root":root,"bounds":bounds}));
}
