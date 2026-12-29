//! 在明確指定的暫存目錄重現效能量測。資料建立與計時分開，見 docs/performance.md。
use serde_json::json;
use std::fs;
use std::path::Path;
use std::time::Instant;
use thala_store::connection::open_for_migration;

#[path = "../tests/support/capture.rs"]
mod capture;

fn jobs(db: &rusqlite::Connection, n: usize, gap: u64, seconds: u64, harness: &str) {
    assert!(n > 0 && matches!(harness, "claude" | "local"));
    db.execute_batch(&format!(
        "BEGIN;
        INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq) VALUES ('par-spec', 1, '{{}}', 'd', 1);
        INSERT INTO workflows(workflow_identity, kind, version, definition_json) VALUES ('par-wf', 'classify_children', 1, '{{}}');
        WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<{n})
        INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id,spec_version, workflow_identity, authorization_version, created_seq)
        SELECT 'claim-'||i, 'claim-'||i, NULL, NULL, 'org/repo', 'm5-trial', 'par-spec', 1, 'par-wf', 1, i FROM ids;
        INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
        stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
        generation, state, is_current, terminal_collected, created_seq, launched_unix)
        SELECT 'job-'||created_seq,1,claim_id,'build','builder','{harness}','haiku','bash','d','d','{{}}','d','r',0,'terminal',1,0,created_seq,created_seq*{gap}+1000 FROM claims;
        INSERT INTO job_result_clock(job_id,attempt,terminal_unix) SELECT job_id,attempt,launched_unix+{seconds} FROM jobs;
        INSERT INTO isolation_probes SELECT job_id,1,'before_agent',1000,2,2,'[]',0,created_seq*5 FROM jobs;
        INSERT INTO isolation_probes SELECT job_id,1,'agent_exited',1000,2,2,'[]',created_seq%53=0,created_seq*5+1 FROM jobs;
        INSERT INTO worktree_digests SELECT job_id,1,'agent_exited',hex(zeroblob(20)),hex(zeroblob(32)),created_seq+3400,created_seq*5+2 FROM jobs;
        INSERT INTO worktree_digests SELECT job_id,1,'before_harvest',hex(zeroblob(20)),printf('%064d',created_seq%97=0),created_seq+3401,created_seq*5+3 FROM jobs;
        COMMIT;"
    )).unwrap();
}

fn write_config(root: &Path) {
    let paths = thala_daemon::config::runtime_paths_from(root, root);
    let config = json!({
        "paths": paths, "repo_dir": root.join("repo"), "harness_tables": [],
        "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
        "discovery_concurrency": 1, "launch_quota_max_age_secs": 60,
        "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 0,
        "kill_grace_secs": 1, "retention_secs": 60, "tick_interval_ms": 10,
        "worktree_capacity": 4, "job_git_identity": ["thala", "thala@example.invalid"],
        "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
        "deployment": "container", "egress_allowlist": {"claude": ["allowed.example"]}
    });
    fs::write(root.join("config.json"), config.to_string()).unwrap();
}

fn prepare(root: &Path, many_sockets: bool, event_rounds: &[usize]) {
    // 只接受新目錄，避免覆蓋既有的資料或設定。
    fs::create_dir(root).unwrap();
    let root = root.canonicalize().unwrap();
    let paths = thala_daemon::config::runtime_paths_from(&root, &root);
    fs::create_dir(&paths.state_dir).unwrap();
    let db = open_for_migration(Path::new(&paths.state_db), None, None).unwrap();
    jobs(
        &open_for_migration(&root.join("doctor.db"), None, None).unwrap(),
        1500,
        1,
        2400,
        "claude",
    );
    let (job_count, rounds, sockets) = if many_sockets {
        (128, 1200, 16)
    } else {
        (512, 256, 1)
    };
    jobs(&db, job_count, 1, 2400, "claude");
    db.execute_batch(&format!(
        r#"INSERT INTO egress_resolutions SELECT job_id,attempt,agent_harness,'["allowed.example"]','["203.0.113.9"]','[]',launched_unix,created_seq FROM jobs;
        WITH RECURSIVE series(k) AS (VALUES(0) UNION ALL SELECT k+1 FROM series WHERE k+1 < {rounds}),
        sockets(s) AS (VALUES(0) UNION ALL SELECT s+1 FROM sockets WHERE s+1 < {sockets})
        INSERT INTO egress_samples(job_id,attempt,proto,socket_state,observed_unix_ms,remote_addr,uid,local_addr)
        SELECT job_id,1,'tcp','ESTABLISHED',launched_unix*1000+k*2000,
               '203.0.113.'||(9+s)||':443',24100,'172.18.0.2:'||(40000+created_seq+{job_count}*s)
        FROM series,jobs,sockets ORDER BY 5;"#
    )).unwrap();
    write_config(&root);
    let mut events = Vec::new();
    for i in 1..=job_count {
        for &j in event_rounds {
            events.push(json!({
                "observed_unix_ms": (1000+i+2*j)*1000+301,
                "container_addr": format!("172.18.0.2:{}",40000+i),
                "remote_addr": "203.0.113.9:443", "proto": "tcp",
                "sni": "allowed.example", "dns_qname": null, "session": "session-1"
            }));
        }
    }
    let raw = root.join("session-1.jsonl");
    fs::write(
        &raw,
        events.iter().map(|e| format!("{e}\n")).collect::<String>(),
    )
    .unwrap();
    let integrity = capture::seal(&raw, [0, 4_000_000_000_000]);
    let input = json!({"session":"session-1","events": events, "integrity": integrity});
    fs::write(root.join("input.json"), input.to_string()).unwrap();
}

fn derive() {
    use thala_domain::candidate::Surface;
    use thala_domain::ids::{AcceptanceCriterionId, EvidenceId, Seq};
    use thala_domain::next_step::derive_next_step;
    use thala_testkit::builders::{
        assert_facts_well_formed, facts_git_for_test, ClaimFactsBuilder,
    };
    use thala_testkit::judgment_stub::JudgmentStub;

    let mut facts = ClaimFactsBuilder::scenario_a();
    let plan = facts.plan.as_mut().unwrap();
    // 沿用範例的 gate、審查和整合標準，擴充前兩種標準及其 evidence。
    for i in facts.spec.acceptance_criteria.len()..1024 {
        let mut criterion = facts.spec.acceptance_criteria[i % 2].clone();
        let mut evidence = facts
            .evidence
            .iter()
            .find(|item| item.criteria.contains(&criterion.id))
            .unwrap()
            .clone();
        let producer = plan.acceptance_mapping[&criterion.id].clone();
        criterion.id = AcceptanceCriterionId::from(format!("ac-{i:04}"));
        plan.acceptance_mapping
            .insert(criterion.id.clone(), producer);
        evidence.id = EvidenceId::from(format!("ev-{i:04}"));
        evidence.criteria = [criterion.id.clone()].into();
        facts.evidence.push(evidence);
        facts.spec.acceptance_criteria.push(criterion);
    }
    let digest = facts.spec.content_digest();
    for item in &mut facts.evidence {
        facts.observed_seq = Seq(facts.observed_seq.0 + 1);
        facts
            .evidence_seq
            .insert(item.id.clone(), facts.observed_seq);
        item.required_surfaces.insert(Surface::Spec, digest);
    }
    assert_facts_well_formed(&facts);
    let git = facts_git_for_test(&facts);
    let judgment = JudgmentStub::unavailable();
    for _ in 0..3 {
        let start = Instant::now();
        let result = derive_next_step(&facts, &git, &judgment);
        eprintln!("derive {:?}", start.elapsed());
        println!("{}", serde_json::to_string(&result).unwrap());
    }
}

fn compare() {
    use thala_domain::projection::{workflow_progress, WorkflowProgress};
    use thala_testkit::builders::{assert_facts_well_formed, ClaimFactsBuilder};

    // 量測第一輪審查前的進度，所有 candidate 都屬於這個 claim 和目前的 spec。
    let mut builder = ClaimFactsBuilder::development_m2();
    const COUNT: usize = 1024;
    for i in 0..COUNT {
        builder = builder.accepted_candidate(&format!("tree-{i:04}"), "T0");
    }
    let mut facts = builder.build();
    facts.workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/compare_tournament.json"
    ))
    .unwrap();
    facts.claim.workflow = facts.workflow.identity();
    facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
    assert_facts_well_formed(&facts);
    for _ in 0..3 {
        let start = Instant::now();
        let progress = workflow_progress(&facts.workflow, &facts);
        eprintln!("compare {:?}", start.elapsed());
        assert_eq!(
            progress,
            WorkflowProgress::Comparisons {
                done: 0,
                required: COUNT * (COUNT - 1) / 2,
            }
        );
        println!("{}", serde_json::to_string(&progress).unwrap());
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args
        .next()
        .expect("請指定 prepare、prepare-dense、prepare-frequent、derive、compare、git 或 doctor");
    if mode == "derive" {
        return derive();
    }
    if mode == "compare" {
        return compare();
    }
    let path = args.next().expect("請指定測試目錄");
    let path = Path::new(&path);
    if mode == "prepare" || mode == "prepare-dense" {
        prepare(path, mode == "prepare-dense", &[0, 10, 50, 160]);
    } else if mode == "prepare-frequent" {
        // 沿用同樣的 512 個 job 與取樣，每 16 輪提供一筆 host 事件。
        prepare(path, false, &(0..256).step_by(16).collect::<Vec<_>>());
    } else if mode == "prepare-jobs" {
        let mut values = args.map(|v| v.into_string().unwrap());
        let n = values.next().unwrap().parse().unwrap();
        let gap = values.next().unwrap().parse().unwrap();
        let seconds = values.next().unwrap().parse().unwrap();
        let harness = values.next().unwrap();
        assert!(values.next().is_none());
        fs::create_dir(path).unwrap();
        let db = open_for_migration(&path.join("db"), None, None).unwrap();
        jobs(&db, n, gap, seconds, &harness);
        write_config(&path.canonicalize().unwrap());
    } else if mode == "git" {
        let git = thala_git::cli::GitCli::open(path).unwrap();
        for _ in 0..3 {
            let start = Instant::now();
            let files = git.tracked_file_baseline(path).unwrap();
            eprintln!("git {:?}", start.elapsed());
            println!("{files:?}");
        }
    } else if mode == "doctor" {
        #[cfg(not(unix))]
        panic!("doctor 隔離探針量測僅支援 Unix");
        #[cfg(unix)]
        {
            let db = thala_store::connection::open_read_only(&path.join("doctor.db")).unwrap();
            for _ in 0..3 {
                let start = Instant::now();
                let entries = thala_daemon::isolation_run::store_derived_doctor_entries(&db);
                eprintln!("doctor {:?}", start.elapsed());
                println!("{entries:?}");
            }
        }
    } else {
        panic!("請指定 prepare、prepare-dense、prepare-frequent、derive、compare、git 或 doctor");
    }
}
