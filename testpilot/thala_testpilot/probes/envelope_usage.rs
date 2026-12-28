use std::collections::BTreeMap;
use std::hint::black_box;
use thala_domain::agent::HarnessKind;
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{UsageRecord, UsageSourceKind};
use thala_domain::ids::JobId;
use thala_domain::job::JobRef;
use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};
use thala_store::connection::StoreError;
type Usage = BTreeMap<(String, Option<String>), Vec<UsageRecord>>;
type Attributed<'a> = Result<Vec<Vec<&'a UsageRecord>>, StoreError>;

#[inline(never)]
fn original<'a>(usage: &'a Usage, rows: &[HarnessEnvelopeRecord]) -> Attributed<'a> {
    rows.iter()
        .map(|row| usage_records_for(usage, row, rows))
        .collect()
}
#[inline(never)]
fn candidate<'a>(usage: &'a Usage, rows: &[HarnessEnvelopeRecord]) -> Attributed<'a> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let index = index_trial_usage(usage, rows)?;
    Ok(rows
        .iter()
        .map(|row| row_usage(&index, row).to_vec())
        .collect())
}
fn next(seed: &mut u64, max: u64) -> usize {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*seed >> 16) % max) as usize
}
fn compare() {
    use HarnessKind::*;
    let kinds = [Pi, Claude, Agy, Codex, Copilot];
    let profiles = [None, Some("a"), Some(""), Some("B"), Some("b")];
    let models = [
        None,
        Some("x"),
        Some("y"),
        Some("模型"),
        Some(""),
        Some("X"),
    ];
    let mut seed = 324562707;
    let mut totals = [0; 5];
    for n in 0..6000 {
        let mut rows = Vec::new();
        let mut usage = Usage::new();
        for _ in 0..next(&mut seed, 20) {
            rows.push(row(
                kinds[next(&mut seed, 5)],
                models[next(&mut seed, 6)],
                profiles[next(&mut seed, 5)],
            ));
        }
        if n % 5 == 2 && !rows.is_empty() {
            rows.push(rows[0].clone());
        }
        if !rows.is_empty() {
            for i in 0..next(&mut seed, 60) {
                let r = &rows[next(&mut seed, rows.len() as u64)];
                let mut h = harness_tag(r.harness).unwrap();
                let mut p = r.profile.clone();
                let mut v = record(&h, r.model.as_deref().unwrap_or("y"));
                v.job.attempt = i as u32;
                match (n % 3, next(&mut seed, 40)) {
                    (0, 0) => h = "missing".into(),
                    (0, 1) => p = Some("unknown".into()),
                    (0, 2) => v.agent_model.model = "other-model".into(),
                    (1, 0) => v.agent_model = AgentModel::local_gate(),
                    (_, 1) => {
                        v.source = UsageSourceKind::Unobservable;
                        v.input_tokens = 0;
                        v.agent_model = AgentModel::local_gate();
                    }
                    (_, 2) => v.source = UsageSourceKind::Unobservable,
                    (_, 3) => v.agent_model.harness = "a".into(),
                    _ => (),
                }
                usage.entry((h, p)).or_default().push(v);
            }
        } else if n % 7 == 0 {
            usage.insert(("unknown".into(), None), vec![record("local", "gate")]);
        }
        let before = original(&usage, &rows).map_err(|e| format!("{e:?}"));
        let after = candidate(&usage, &rows).map_err(|e| format!("{e:?}"));
        assert_eq!(before, after, "case {n}");
        totals[match before {
            Ok(ref v) if v.is_empty() => 0,
            Ok(_) => 1,
            Err(ref e) if e.contains("local gate") => 2,
            Err(_) => 3,
        }] += 1;
        let mut envelope = TrialEnvelopeRecord {
            per_harness: vec![],
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            claude_kilo_tokens_per_basis_point: BTreeMap::new(),
            per_claim_job_max: 24,
            warn_basis_points: 8000,
            suspend_basis_points: 10000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7200,
        };
        for _ in 0..next(&mut seed, 30) {
            let k = kinds[next(&mut seed, 5)];
            let tag = harness_tag(k).unwrap();
            let model = models[next(&mut seed, 6)].unwrap_or("y");
            envelope.claude_kilo_tokens_per_basis_point.insert(
                AgentModel {
                    harness: tag,
                    model: model.to_string(),
                },
                next(&mut seed, 8) as u64,
            );
        }
        for r in &rows {
            let a = old_rate(&envelope, r).map_err(|e| format!("{e:?}"));
            let b = new_rate(&envelope, r).map_err(|e| format!("{e:?}"));
            assert_eq!(a, b);
            totals[4] += 1;
        }
    }
    println!(
        "{} {} {} {} {}",
        totals[0], totals[1], totals[2], totals[3], totals[4]
    );
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 1 {
        compare();
        return;
    }
    let count: usize = args[2].parse().unwrap();
    let size: usize = args[3].parse().unwrap();
    let iter: usize = args[4].parse().unwrap();
    let mut usage = Usage::new();
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        rows.push(row(
            HarnessKind::Pi,
            Some(&format!("model-{i}")),
            Some("default"),
        ));
    }
    let v = usage
        .entry(("pi".into(), Some("default".into())))
        .or_default();
    for i in 0..size {
        let mut item = record("pi", &format!("model-{}", i % count));
        item.job.attempt = i as u32;
        v.push(item);
    }
    let run = if args[1] == "new" {
        candidate
    } else {
        original
    };
    let t = cpu();
    let mut check = 0;
    for _ in 0..iter {
        let got = run(black_box(&usage), black_box(&rows)).unwrap();
        assert_eq!(got.iter().map(Vec::len).sum::<usize>(), size);
        check += black_box(got)
            .iter()
            .flatten()
            .map(|r| r.job.attempt as u64)
            .sum::<u64>();
    }
    println!("{} {count} {size} {iter} {} {check}", args[1], cpu() - t);
}
