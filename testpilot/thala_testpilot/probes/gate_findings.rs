use std::{collections::BTreeMap, fs, path::Path, time::Instant};
use thala_domain::{
    evidence::{Evidence, EvidenceProducer, EvidenceVerdict, Finding},
    job::{JobIsolation, LaunchKind, LaunchRecord},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let mut host = BTreeMap::from([
        ("GH_TOKEN".into(), "host-one".to_owned()),
        ("GITHUB_TOKEN".into(), "host-two".to_owned()),
        ("VERTEX_API_KEY".into(), "host-three".to_owned()),
        ("GOOGLE_CLOUD_API_KEY".into(), "cloud-1".to_owned()),
        (
            "GOOGLE_APPLICATION_CREDENTIALS".into(),
            "fake-zero".to_owned(),
        ),
        ("GH_ENTERPRISE_TOKEN".into(), "fake-enterprise".to_owned()),
    ]);
    for i in 0..args[2].parse::<usize>().unwrap() {
        host.insert(format!("ARG{i}"), "padding1".repeat(1024));
    }
    let facts = ClaimFactsBuilder::scenario_a();
    let job = &facts.jobs[0];
    let mut evidence = facts
        .evidence
        .into_iter()
        .find(|ev| matches!(ev.producer, EvidenceProducer::Gate { .. }))
        .unwrap();
    let EvidenceProducer::Gate { identity: gate } = evidence.producer else {
        unreachable!()
    };
    let launch = LaunchRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        stage: job.stage.clone(),
        persona: job.persona,
        kind: LaunchKind::Gate {
            gate,
            command: "run".into(),
            required_environment: "fixture".into(),
            runner: None,
        },
        agent_model: job.agent_model.clone(),
        shell: job.shell,
        shell_program: "sh".into(),
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: thala_domain::digest::Digest::of(&job.input),
        skill_list_digest: job.input.skill_list_digest,
        materialized_skills: vec![],
        skill_mount: "".into(),
        runtime_instance_id: "fixture".into(),
        nonce: "fixture".into(),
        isolation: JobIsolation::UidSeparated,
        worktree_path: None,
        job_home: "".into(),
        argv: vec![],
        env: BTreeMap::from([
            ("GH_TOKEN".into(), "job-one".to_owned()),
            ("GITHUB_TOKEN".into(), String::new()),
        ]),
        uid_gid: None,
        timeout_secs: 1,
        launch_commit: None,
        worktrees_before: Default::default(),
        seed_digests: Default::default(),
        checkout_baseline_digest: None,
        build_input: None,
    };
    let mut elapsed = 0;

    for name in std::fs::read_to_string(&args[1]).unwrap().lines() {
        evidence.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        let start = Instant::now();
        fill_gate_findings(Some(&mut evidence), &launch, Path::new(name), &host);
        elapsed += start.elapsed().as_nanos();
        let EvidenceVerdict::Fail { findings } = evidence.verdict else {
            unreachable!()
        };
        println!("{}", serde_json::to_string(&findings).unwrap());
        std::hint::black_box(findings);
    }
    eprintln!("{elapsed}");
}
