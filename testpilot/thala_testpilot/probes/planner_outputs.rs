use std::{hint::black_box, time::Instant};
use thala_domain::{
    evidence::{EvidenceProducer, EvidenceVerdict},
    ids::{ClaimId, EvidenceId, JobId, PlanId, Seq},
    job::{JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope},
    next_step::plan_review as pr,
    persona::Persona,
    plan::{Plan, PlanTask},
};
use thala_testkit::builders::{reviewer_model, ClaimFactsBuilder};
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let pair = !a.is_empty();
    for s in 0..if pair { 1 } else { 4096 } {
        let mut seed = s as u64 + 29;
        let mut draw = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize
        };
        let (n, width, reps, mode) = if pair {
            (
                a[0].parse::<usize>().unwrap(),
                a[1].parse::<usize>().unwrap(),
                a[3].parse::<usize>().unwrap(),
                a[2].as_str(),
            )
        } else {
            (s % 26, 26, 1, "compare")
        };
        let mut facts = ClaimFactsBuilder::scenario_a();
        let template = facts.jobs[0].clone();
        let ev = facts.evidence[0].clone();
        let base = facts.plan.as_ref().unwrap().clone();
        facts.jobs.clear();
        facts.evidence.clear();
        facts.pending_results.clear();
        let mut probe = base.clone();
        for j in 0..n {
            let i = if pair { j } else { draw() % (n * 2 / 3 + 1) };
            let mut job = template.clone();
            job.r#ref.job = JobId::from(format!("job-{i:06}"));
            job.r#ref.attempt = if pair { 1 } else { (draw() % 2 + 1) as u32 };
            job.persona = Persona::Planner;
            job.state = JobState::Terminal { collected: true };
            job.current = true;
            let instance = format!("rt-{i}");
            job.last_runtime_envelope = Some(RuntimeEnvelope {
                runtime_instance_id: instance.clone(),
                pid: 1,
                process_start_time: 1,
                process_group_id: 1,
                nonce: "x".into(),
            });
            if !pair {
                if draw() % 7 == 0 {
                    job.persona = Persona::Reviewer;
                }
                if draw() % 5 == 0 {
                    job.agent_model = reviewer_model()
                }
                if draw() % 11 == 0 {
                    job.state = JobState::Ready;
                }
                if draw() % 9 == 0 {
                    job.current = false
                }
            }
            if pair && mode == "unmatched" {
                job.persona = Persona::Reviewer;
            }
            let result_seq = Seq(if pair {
                j as u64 + 1
            } else {
                (draw() % 4) as u64
            });
            let mut plan = base.clone();
            plan.id = PlanId::from(format!("p-{}", if pair { j } else { draw() % 3 }));
            plan.revision = if pair { 1 } else { (draw() % 3) as u32 };
            if !pair && draw() % 8 == 0 {
                plan.claim = ClaimId::from("wrong");
            }
            plan.tasks = vec![PlanTask {
                text: format!(
                    "{}-{}",
                    if pair { j } else { draw() % 3 },
                    "v".repeat(width)
                ),
                done: false,
            }];
            if (pair && j == n / 2) || (!pair && draw() % 4 == 0) {
                probe = plan.clone();
            }
            let mut payload = serde_json::to_value(&plan).unwrap();
            if !pair {
                match draw() % 9 {
                    0 => payload = serde_json::json!({"x":"?"}),
                    1 => payload["extra"] = serde_json::json!([null]),
                    2 => payload["claim"] = serde_json::Value::Null,
                    _ => {}
                }
            }
            if pair && mode == "tail-invalid" && j >= n.saturating_sub(3) {
                payload["extra"] = serde_json::json!([null]);
            }
            let mut r = JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: instance,
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: job.input.expected_build,
                },
                outcome: JobOutcome::Completed { payload },
                used_skills: Vec::new(),
                result_seq,
                terminal_exit: Some(0),
            };
            if !pair && draw() % 13 == 0 {
                r.binding.runtime_instance_id = "bad".into();
            }
            if !pair || mode == "review" {
                let mut e = ev.clone();
                e.id = EvidenceId::from(format!("e-{j}"));
                e.accepted = pair || draw() % 5 > 0;
                e.producer = EvidenceProducer::Reviewer { round: 1 };
                e.provenance.persona = Persona::Reviewer;
                if pair || draw() % 3 > 0 {
                    e.provenance.agent_model = reviewer_model();
                }
                if !pair && draw() % 2 == 0 {
                    e.verdict = EvidenceVerdict::Fail { findings: vec![] }
                }
                e.subject = pr::subject(&plan);
                facts
                    .evidence_seq
                    .insert(e.id.clone(), Seq((draw() % 6) as u64));
                facts.evidence.push(e);
            }
            facts.jobs.push(job);
            facts.pending_results.push(r);
        }
        if !pair && draw() % 2 == 0 {
            facts.pending_results.reverse();
        }
        let mark = pr::review_stage(&probe).id;
        if pair {
            let mut count = 0usize;
            let t = Instant::now();
            for _ in 0..reps {
                count += match mode {
                    "all" => black_box(pr::planner_outputs(black_box(&facts))).len(),
                    "review" => black_box(pr::latest_review(black_box(&facts), &probe))
                        .map_or(0, |e| e.id.as_ref().len()),
                    "stage" => black_box(pr::plan_for_stage(black_box(&facts), &mark))
                        .map_or(0, |(p, _)| p.id.as_ref().len()),
                    _ => black_box(pr::latest_output(black_box(&facts)))
                        .map_or(0, |(p, _)| p.id.as_ref().len()),
                }
            }
            let elapsed = t.elapsed().as_nanos();
            if n >= 5 && mode != "unmatched" {
                assert!(count > 0);
            }
            println!("{count} {elapsed}");
        } else {
            let all = pr::planner_outputs(&facts);
            let latest = pr::latest_output(&facts);
            let stage = pr::plan_for_stage(&facts, &mark);
            let reviewer = pr::latest_review(&facts, &probe);
            let key = |p: &Plan| thala_domain::digest::Digest::of(p);
            println!(
                "{s} {}",
                serde_json::to_string(&(
                    all.iter()
                        .map(|(p, j, seq)| (key(p), &j.r#ref, &j.agent_model, seq))
                        .collect::<Vec<_>>(),
                    latest
                        .as_ref()
                        .map(|(p, j)| (key(p), &j.r#ref, &j.agent_model)),
                    stage
                        .as_ref()
                        .map(|(p, j)| (key(p), &j.r#ref, &j.agent_model)),
                    reviewer.map(|e| (&e.id, &e.verdict))
                ))
                .unwrap()
            );
        }
    }
}
