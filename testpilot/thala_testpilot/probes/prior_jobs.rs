use std::{hint::black_box, time::Instant};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::ids::{CommitId, DecisionId, JobId, NonEmptyString, Seq, StageId};
use thala_domain::job::JobState;
use thala_domain::next_step::derive_next_step;
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};
use thala_testkit::judgment_stub::JudgmentStub;
fn main() {
    let args: Vec<usize> = std::env::args()
        .skip(1)
        .map(|v| v.parse().unwrap())
        .collect();
    let timing = !args.is_empty();
    let (cases, base_n, base_m, repeat) = if timing {
        (1, args[0], args[1], args[2])
    } else {
        (2048, 0, 0, 1)
    };
    for i in 0..cases {
        let (n, m) = if timing {
            (base_n, base_m)
        } else {
            ((i % 32) + 1, (i * 19) % 69)
        };
        let mut facts = ClaimFactsBuilder::scenario_a();
        let template = facts
            .jobs
            .iter()
            .find(|j| j.stage == StageId::from("build"))
            .unwrap()
            .clone();
        facts.pending_results.clear();
        let mut rand = (i + 1) as u64;
        let mut draw = || {
            rand = rand.wrapping_mul(6364136223846793005).wrapping_add(1);
            (rand >> 32) as usize
        };
        for k in 0..n {
            let mut job = template.clone();
            let p = if timing { k } else { draw() % (n / 2 + 1) };
            job.r#ref.job = JobId::from(format!("older-{p}"));
            job.r#ref.attempt = if timing { 1 } else { (1 + draw() % 2) as u32 };
            job.current = false;
            if !timing && draw() % 3 == 0 {
                job.stage = StageId::from("other");
            }
            if !timing && draw() % 3 == 0 {
                job.state = JobState::Ready
            }
            if !timing && draw() % 5 == 0 {
                job.persona = thala_domain::persona::Persona::Reviewer;
            }
            facts.jobs.push(job);
        }
        for k in 0..m {
            let mut job = if timing {
                facts.jobs[n - k % n].r#ref.clone()
            } else {
                facts.jobs[1 + draw() % n].r#ref.clone()
            };
            if !timing && draw() % 4 == 0 {
                job.attempt = 42
            }
            facts.decisions.push(Decision {
                id: DecisionId::from(format!("d{k}")),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::CandidateNotRetained {
                    job,
                    commit: CommitId::from("older"),
                    reason: NonEmptyString::new("none").unwrap(),
                },
                seq: Seq(500 + k as u64),
            });
        }
        let git = facts_git_for_test(&facts);
        let stub = JudgmentStub::unavailable();
        let mut total = 0u128;
        for iter in 0..repeat {
            let t = Instant::now();
            let step = black_box(derive_next_step(black_box(&facts), &git, &stub));
            total += t.elapsed().as_nanos();
            if iter == 0 {
                println!("{}", serde_json::to_string(&step).unwrap());
            }
        }
        if timing {
            eprintln!("{total}");
        }
    }
}
