use std::hint::black_box;
use thala_domain::ids::JobId;
use thala_domain::job::JobRef;
use thala_domain::trial::{ProviderKind, ProviderThrottleRecord, TrialEnvelopeRecord};
fn main() {
    let mut envelope = throttle_envelope();
    let mut state = 99173u64;
    let mut pick = |n| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 19) % n
    };
    let kind = ProviderKind::Anthropic;
    for round in 0..65536 {
        envelope.max_consecutive_429 = pick(15) as u32;
        envelope.cooldown_secs = if round % 19 == 0 { u64::MAX } else { pick(120) };
        let base = match round % 5 {
            0 => u64::MAX - 53,
            1 => 0,
            _ => pick(400),
        };
        let now = base.saturating_add(pick(96));
        let mut events: Vec<_> = (0..pick(90))
            .map(|_| ProviderThrottleRecord {
                id: String::new(),
                provider: if pick(7) > 0 {
                    kind
                } else {
                    ProviderKind::Github
                },
                observed_unix: base.saturating_add(pick(106)),
                retry_after_secs: None,
                job: None,
            })
            .collect();
        let mut successes: Vec<_> = (0..pick(108))
            .map(|_| base.saturating_add(pick(106)))
            .collect();
        if round % 2 == 0 {
            events.sort_unstable_by_key(|e| e.observed_unix);
        }
        if round % 3 == 0 {
            successes.sort_unstable();
        }
        let subset = events
            .iter()
            .filter(|e| e.provider == kind)
            .cloned()
            .collect::<Vec<_>>();
        let a = original::derive_throttle_state(&subset, &successes, now, &envelope);
        let b = candidate::derive_throttle_state(
            events.iter().filter(|e| e.provider == kind),
            &successes,
            now,
            &envelope,
        );
        assert_eq!(a, b, "{round}");
    }
    println!("65536");
    for &(n, s, mix) in &[
        (8usize, 4usize, false),
        (16384, 2048, false),
        (16384, 300000, true),
        (262144, 0, false),
        (0, 300000, true),
    ] {
        let events: Vec<_> = (0..n)
            .map(|i| ProviderThrottleRecord {
                id: format!("thr-{}", i),
                provider: kind,
                observed_unix: i as u64,
                retry_after_secs: None,
                job: Some(JobRef {
                    job: JobId::from(format!("long-job-id-{:046}", i)),
                    attempt: 1,
                }),
            })
            .collect();
        let successes: Vec<_> = (0..s)
            .map(|i| if mix { pick(1000000) } else { i as u64 })
            .collect();
        let loops = if n < 16 && s < 16 {
            50000
        } else if n < 20000 && s < 20000 {
            36
        } else {
            1
        };
        let mut times = [vec![], vec![]];
        let mut value = None;
        for rep in 0..10 {
            for variant in [rep % 2, 1 - rep % 2] {
                let start = std::time::Instant::now();
                for _ in 0..loops {
                    let it = black_box(&events).iter().filter(|e| e.provider == kind);
                    let result = if variant == 0 {
                        let subset = it.cloned().collect::<Vec<_>>();
                        original::derive_throttle_state(
                            &subset,
                            black_box(&successes),
                            500000,
                            &envelope,
                        )
                    } else {
                        candidate::derive_throttle_state(
                            it,
                            black_box(&successes),
                            500000,
                            &envelope,
                        )
                    };
                    assert_eq!(result, *value.get_or_insert(result));
                }
                if rep > 0 {
                    times[variant].push(start.elapsed().as_nanos() / loops)
                }
            }
        }
        for t in &mut times {
            t.sort_unstable();
        }
        println!(
            "events-{n}-successes-{s}-mixed-{mix} {} {}",
            times[0][4], times[1][4]
        );
    }
}
fn throttle_envelope() -> thala_domain::trial::TrialEnvelopeRecord {
    thala_domain::trial::TrialEnvelopeRecord {
        tokens_per_job_p90: None,
        tokens_per_job_p90_by_route: None,
        per_harness: vec![],
        per_claim_job_max: 24,
        warn_basis_points: 8_000,
        suspend_basis_points: 10_000,
        max_consecutive_429: 6,
        cooldown_secs: 300,
        throttle_suspend_secs: 7_200,
        claude_kilo_tokens_per_basis_point: Default::default(),
    }
}
