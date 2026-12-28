#![allow(dead_code)]
use rusqlite::Connection;
use std::{collections::BTreeMap, hint::black_box};
use thala_domain::{
    agent::HarnessKind,
    authorization::AgentModel,
    budget::{usage_units, BudgetUnitKind, UsageRecord, UsageSourceKind},
    ids::JobId,
    job::JobRef,
    measurement::{
        ArmKind, CohortItemKey, ControlReviewRecord, ControlSampleRecord, MeasurementFreezeRecord,
    },
    trial::{
        EnvelopeCondition, EnvelopeLimitKind, EnvelopeUsageView, HarnessEnvelopeRecord,
        TrialEnvelopeRecord,
    },
};
use thala_store::connection::StoreError;
const TARGET_REPO: &str = "org/repo";
fn summary(row: &HarnessEnvelopeRecord, used: u64, primary: u64, control: u64) -> EnvelopeRowUsage {
    EnvelopeRowUsage {
        view: EnvelopeUsageView {
            harness: row.harness,
            profile: row.profile.clone(),
            model: row.model.clone(),
            trial_used_basis_points: used as u32,
            account_exhausted: false,
            condition: EnvelopeCondition::Within,
            observed_unix: 42,
        },
        thala_used: primary,
        control_used: control,
        trial_estimated_jobs: 0,
        trial_over: false,
    }
}
type Output = Result<(Vec<(u64, u64, u64)>, String), StoreError>;
fn setup() -> (Connection, MeasurementFreezeRecord) {
    let mut freeze: MeasurementFreezeRecord = serde_json::from_str(FREEZE).unwrap();
    freeze.control_group_schema_revision = "m5-control-1".into();
    freeze.envelope.claude_kilo_tokens_per_basis_point.clear();
    for i in 0..8 {
        freeze
            .envelope
            .claude_kilo_tokens_per_basis_point
            .insert(model("claude", i), i as u64 + 2);
    }
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE jobs(job_id,attempt,claim_id,agent_harness,agent_model,created_seq);
 CREATE TABLE claims(claim_id,root_claim_id,repo,issue_ref);
 CREATE TABLE authorization(claim_id,version,content_json);
 CREATE TABLE claim_clock(claim_id,submitted_unix);
 CREATE TABLE measurement_freezes(freeze_digest,installed_unix,installed_seq);
 CREATE TABLE job_api_reservations(job_id,attempt,profile,budget_id,reservation_id);
 CREATE TABLE subscription_reservations(job_id,attempt,subscription,quota_pct);
 CREATE TABLE claim_lanes(claim_id);
 CREATE TABLE budgets(budget_id,scope,unit_kind);
 CREATE TABLE budget_ledger(budget_id,reservation_id,kind,amount);
 INSERT INTO claims VALUES('c','c','org/repo','#1');
 INSERT INTO claim_clock VALUES('c',12);
 INSERT INTO budgets VALUES('b','api','kilo_tokens');
 INSERT INTO jobs VALUES('p',1,'c','pi','m0',9), ('q',1,'c','claude','m0',11), ('r',1,'c','copilot','m0',12),('s',1,'c','pi','m1',14);
 INSERT INTO job_api_reservations VALUES('p',1,'p','b','rp'), ('s',1,'p','b','rs');
 INSERT INTO subscription_reservations VALUES('q',1,'claude',7);
 INSERT INTO budget_ledger VALUES('b','rp','reserve',13), ('b','rs','reserve',9223372036854775807);").unwrap();
    let d = freeze.freeze_digest.to_string();
    db.execute("INSERT INTO measurement_freezes VALUES(?1,2,3)", [&d])
        .unwrap();
    db.execute(
        "INSERT INTO authorization VALUES('c',1,json_object('measurement_freeze',?1))",
        [&d],
    )
    .unwrap();
    (db, freeze)
}
fn model(h: &str, i: usize) -> AgentModel {
    AgentModel {
        harness: h.into(),
        model: format!("m{i}"),
    }
}
fn row(k: HarnessKind, m: Option<usize>) -> HarnessEnvelopeRecord {
    HarnessEnvelopeRecord {
        harness: k,
        profile: (k == HarnessKind::Pi).then(|| "p".into()),
        model: m.map(|i| format!("m{i}")),
        limit: match k {
            HarnessKind::Claude => EnvelopeLimitKind::WeeklyQuotaBasisPoints(10000),
            HarnessKind::Copilot => EnvelopeLimitKind::Requests(1000),
            _ => EnvelopeLimitKind::KiloTokens(10000),
        },
        share_basis_points: None,
    }
}
fn sample(h: &str, i: usize, len: usize, review: bool) -> ControlSampleRecord {
    let mut v = control_sample(ArmKind::DirectSubagent, 1001);
    v.agent_model = model(h, i);
    v.reviewer = model(h, i);
    v.raw_usage_digest = "e".repeat(64);
    v.notes = "n".repeat(len);
    v.requests = 3;
    if review {
        v.review = Some(ControlReviewRecord {
            candidate_commit: "a".repeat(40),
            reviewed_commit: "a".repeat(40),
            raw_usage_digest: "b".repeat(64),
            usage_source: UsageSourceKind::ApiResponse,
            started_unix: 1,
            finished_unix: 2,
            input_tokens: 2,
            output_tokens: 3,
            cache_read_tokens: 997,
            cache_write_tokens: 2,
            requests: 5,
        });
    }
    v
}
fn next(seed: &mut u64, n: usize) -> usize {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    ((*seed >> 12) as usize) % n
}
fn check(db: &Connection, freeze: &mut MeasurementFreezeRecord) {
    use HarnessKind::*;
    use UsageSourceKind::*;
    let mut seed = 1245246941253615;
    let mut counts = BTreeMap::new();
    let mut nitems = 0;
    for n in 0..6000 {
        let mut rows = vec![row(Pi, None), row(Claude, None), row(Copilot, None)];
        match n % 11 {
            0 => rows.push(row(Pi, Some(0))),
            1 => {
                rows[0].model = Some("m2".into());
                rows.push(row(Pi, Some(0)))
            }
            2 => {
                let mut dup = row(Claude, Some(1));
                dup.profile = Some("p2".into());
                rows.push(dup);
                rows.push(row(Claude, Some(1)))
            }
            3 => rows.clear(),
            4 => rows.push(row(Pi, None)),
            5 => {
                rows.swap(0, 2);
                rows[1].model = Some("m0".into());
            }
            _ => {}
        };
        freeze.envelope.per_harness = rows;
        freeze.control_group_schema_revision = match n % 19 {
            3 | 4 => "m5-control-2",
            5 => "unrecognized",
            _ => "m5-control-1",
        }
        .into();
        let mut entries = Vec::new();
        for i in 0..next(&mut seed, 15) {
            let h = ["pi", "copilot", "claude"][next(&mut seed, 3)];
            let mut v = sample(
                h,
                next(&mut seed, 3),
                next(&mut seed, 100),
                next(&mut seed, 4) != 0,
            );
            v.reviewer = model(
                ["pi", "claude", "copilot"][next(&mut seed, 3)],
                next(&mut seed, 4),
            );
            v.usage_source = match next(&mut seed, 7) {
                0 => Unobservable,
                1 => ApiResponse,
                _ => HarnessEvents,
            };
            if let Some(review) = &mut v.review {
                if next(&mut seed, 8) == 1 {
                    review.usage_source = Unobservable
                }
                if next(&mut seed, 8) == 6 {
                    review.reviewed_commit.clear()
                }
            };
            if next(&mut seed, 8) == 1 {
                v.arm = ArmKind::Thala;
            }
            if next(&mut seed, 6) == 0 {
                v.input_tokens = u64::MAX;
                v.requests = u64::MAX;
            }
            if next(&mut seed, 8) == 0 {
                v.agent_model.model = "not-present".to_string();
            }
            if i == 0 && n % 7 == 0 {
                v.agent_model = model("pi", 1);
                v.usage_source = Unobservable;
            }
            entries.push(v);
        }
        let trial = UsageRecord {
            job: JobRef {
                job: JobId::from("job"),
                attempt: 1,
            },
            agent_model: model("claude", n % 4),
            source: HarnessEvents,
            input_tokens: (n % 5000) as u64,
            output_tokens: 999,
            cache_write_tokens: 1,
            cache_read_tokens: 2,
            cost_micros: None,
        };
        let a = old::run(db, freeze, &entries, &[&trial], true).map_err(|e| format!("{e:?}"));
        let b = new::run(db, freeze, &entries, &[&trial], true).map_err(|e| format!("{e:?}"));
        assert_eq!(a, b, "{n}");
        nitems += entries.len();
        *counts
            .entry(a.err().unwrap_or_else(|| "ok".into()))
            .or_insert(0usize) += 1;
    }
    println!(
        "{} {nitems} {}",
        counts.values().sum::<usize>(),
        counts.len()
    );
    for (k, v) in counts {
        eprintln!("{v} {k}")
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let (db, mut freeze) = setup();
    if args.len() == 1 {
        check(&db, &mut freeze);
        return;
    }
    let count: usize = args[2].parse().unwrap();
    let size: usize = args[3].parse().unwrap();
    let len: usize = args[4].parse().unwrap();
    let repeat: usize = args[5].parse().unwrap();
    freeze.envelope.per_harness = (0..count).map(|i| row(HarnessKind::Pi, Some(i))).collect();
    let samples: Vec<_> = (0..size)
        .map(|i| sample("pi", i % count, len, true))
        .collect();
    let run = if args[1] == "old" { old::run } else { new::run };
    let start = cpu();
    let mut sum = 0;
    for _ in 0..repeat {
        let out = run(
            black_box(&db),
            black_box(&freeze),
            black_box(&samples),
            &[],
            false,
        )
        .unwrap();
        sum += out.0.iter().map(|x| x.0).sum::<u64>();
    }
    let total_duration = cpu() - start;
    assert_eq!(sum, 4 * (repeat * size) as u64);
    println!(
        "{} {count} {size} {len} {repeat} {total_duration} {sum}",
        args[1]
    );
}
