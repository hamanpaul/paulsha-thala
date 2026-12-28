use thala_domain::{
    authorization::AgentModel,
    budget::{Units, UsageRecord, UsageSourceKind::*},
    ids::JobId,
    job::JobRef,
    measurement::{normalized_cost, PriceRecord, PriceTableRecord},
};
fn main() {
    let mut args = std::env::args().skip(1);
    let mix = args.next().unwrap();
    let n: usize = args.next().unwrap().parse().unwrap();
    let reps: usize = args.next().unwrap().parse().unwrap();
    let price_count = match mix.as_str() {
        "prices" => n,
        "mixed" => 11,
        _ => 1,
    };
    let model = |i: usize| AgentModel {
        harness: "test".into(),
        model: format!("m{:06}", i % price_count),
    };
    let table = PriceTableRecord {
        revision: "r".into(),
        currency: "USD".into(),
        effective_date: "2000-01-01".into(),
        entries: (0..price_count)
            .map(|i| PriceRecord {
                agent_model: model(i),
                input_micros_per_mtok: 1_000_000 + i as u64,
                output_micros_per_mtok: 2_000_000 + i as u64,
                cache_read_micros_per_mtok: 100_000,
                cache_write_micros_per_mtok: 0,
                per_request_micros: Some(i as u64),
            })
            .collect(),
    };
    let mut rows = Vec::new();
    let mut bounds = Vec::new();
    for i in 0..n {
        let id = if mix == "shuffled" || mix == "mixed" {
            (i * 49937) % n
        } else {
            i
        };
        let job = JobRef {
            job: JobId::from(format!("j-{id:08}")),
            attempt: 1 + (i % 3) as u32,
        };
        let source = if mix == "observed"
            || mix == "prices"
            || mix == "mixed" && i % 5 != 0
            || mix == "rare" && i + 1 < n
        {
            ApiResponse
        } else {
            Unobservable
        };
        rows.push(UsageRecord {
            job: job.clone(),
            agent_model: model(i),
            source,
            input_tokens: i as u64,
            output_tokens: 112,
            cache_read_tokens: 89,
            cache_write_tokens: 123,
            cost_micros: None,
        });
        if mix != "mixed" || i % 17 != 0 {
            bounds.push((job.clone(), Units((i + 1) as u64)));
            if mix == "mixed" && i % 7 == 0 {
                bounds.push((job, Units(1_000_000)))
            }
        }
    }
    if mix == "reverse" {
        bounds.reverse()
    }
    let f = || {
        normalized_cost(
            std::hint::black_box(&rows),
            std::hint::black_box(&bounds),
            std::hint::black_box(&table),
        )
    };
    let check = f();
    let cpu_start = cpu();
    let begin = std::time::Instant::now();
    for _ in 0..reps {
        assert_eq!(f(), check)
    }
    println!(
        "{} {} {} {} {}",
        begin.elapsed().as_nanos(),
        cpu() - cpu_start,
        check.micros,
        check.estimated_jobs,
        check.unpriced_jobs
    );
}
