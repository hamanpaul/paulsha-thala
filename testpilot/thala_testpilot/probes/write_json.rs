use std::hint::black_box;

use thala_domain::digest::{canonical_json, canonical_json_with_digest, Digest};
use thala_domain::ids::{ClaimId, Seq};

fn main() {
    let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
    let mut request = shadow_input(&facts.claim.id, 0, serde_json::Value::Null).request;
    let plan = facts.plan.unwrap();
    macro_rules! run {
        ($key:expr,$value:expr,$repeat:expr) => {{
            let value = $value;
            let run = |is_new: bool| {
                let (bytes, digest) = if is_new {
                    canonical_json_with_digest(black_box(value))
                } else {
                    (
                        canonical_json(black_box(value)),
                        Digest::of(black_box(value)),
                    )
                };
                (String::from_utf8(bytes).unwrap(), digest.to_string())
            };
            let x = run(true);
            assert_eq!(x, run(false));
            for i in 0..10 {
                for new in if i % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let start = cpu();
                    for _ in 0..$repeat {
                        black_box(run(new));
                    }
                    println!("{} {} {} {} {}", $key, x.0.len(), i, new, cpu() - start);
                }
            }
        }};
    }
    run!("plan", &plan, 400);
    run!("call", &request, 2000);
    if let thala_domain::judgment::JudgmentInput::AgentSelection { eligible, .. } =
        &mut request.input
    {
        eligible.resize(1024, eligible[0].clone());
    }
    run!("large", &request, 16);
}
