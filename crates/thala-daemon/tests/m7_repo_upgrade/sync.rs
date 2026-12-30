use super::*;
use thala_domain::evidence::{EvidenceProducer, EvidenceSubject};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::Gate;
use thala_domain::merge_queue::MergeQueueEvent;
use thala_store::merge_queue;

fn wait_for_claim(
    daemon: &mut common::daemon::DaemonProcess,
    db: &Connection,
    id: &ClaimId,
    ready: impl Fn(&thala_domain::projection::DerivedViewRecord) -> bool,
) -> ClaimFacts {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if facts::load_derived_view(db, id)
            .unwrap()
            .as_ref()
            .is_some_and(&ready)
        {
            return facts::load_claim_facts(db, id).unwrap();
        }
        assert!(
            Instant::now() < deadline && daemon.try_wait().unwrap().is_none(),
            "claim {id} 未就緒 {:?} {}",
            facts::load_derived_view(db, id),
            common::daemon::stderr_text(daemon)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn awaiting_approval(view: &thala_domain::projection::DerivedViewRecord) -> bool {
    view.questions
        .iter()
        .any(|q| matches!(q, Question::FinalApproval(_)))
}

fn upstream(alpha: &TestRuntime) -> TestRuntime {
    let source = TestRuntime::new().unwrap();
    source
        .git_fixture(&["fetch", alpha.repo_dir.to_str().unwrap(), "main"])
        .unwrap();
    source
        .git_fixture(&["reset", "--hard", "FETCH_HEAD"])
        .unwrap();
    source
}

fn advance_gate(alpha: &TestRuntime, config: &DaemonConfig, ship_required: bool) -> Gate {
    let source = upstream(alpha);
    let path = source.repo_dir.join(".thala/gates/integration.json");
    let mut gate: Gate = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    gate.revision.0 += 1;
    gate.ship_required = ship_required;
    gate.implementation_paths
        .insert(gate.how_to_execute.clone());
    fs::write(&path, serde_json::to_vec(&gate).unwrap()).unwrap();
    source.git_fixture(&["commit", "-qam", "gate"]).unwrap();
    let output = common::cli::run(
        alpha,
        config,
        &["sync-target", source.repo_dir.to_str().unwrap()],
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        common::worktree::checkout(alpha),
        common::worktree::checkout(&source)
    );
    gate
}

#[test]
fn newer_ship_required_gate_triggers_planning_without_rewriting_pins() {
    let alpha = TestRuntime::new().unwrap();
    let (config, scenario) = setup(&alpha);
    let (db, id, instance) = submit_alpha(&alpha, &config, &scenario);
    tick(&alpha, &config, &instance);
    let v2 = advance_gate(&alpha, &config, true);
    tick(&alpha, &config, &instance);
    let state = facts::load_claim_facts(&db, &id).unwrap();
    assert_eq!(
        state.gate_sources[&v2.identity()],
        common::worktree::checkout(&alpha)
    );
    assert!(state
        .plan
        .unwrap()
        .gate_pins
        .iter()
        .any(|pin| pin.gate == v2.id && pin.revision.0 == 1));
    assert!(state.decisions.is_empty());
    assert_eq!(state.gates.len(), 3);
    assert!(
        state.jobs.iter().any(|j| j.stage.as_ref() == "planning"),
        "{:?}",
        facts::load_derived_view(&db, &id)
    );
}

#[test]
fn fast_forward_registers_gates_on_open_claim_tick_and_renews_ship_evidence() {
    let alpha = TestRuntime::new().unwrap();
    let (config, scenario) = setup(&alpha);
    let (db, id, instance) = submit_alpha(&alpha, &config, &scenario);
    let first = common::worktree::checkout(&alpha);
    assert_eq!(
        db.query_row("SELECT count(*) FROM gates", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        0
    );

    tick(&alpha, &config, &instance);
    let mut daemon = common::daemon::spawn_daemon(&alpha, &config).unwrap();
    let before = wait_for_claim(&mut daemon, &db, &id, awaiting_approval);
    drop(daemon);
    let gate = before
        .gates
        .iter()
        .find(|g| g.id.as_ref() == "integration")
        .unwrap();
    assert_eq!(before.gate_sources[&gate.identity()], first);
    let old = &before.ship_candidates[0];
    let pinned = EvidenceProducer::Gate {
        identity: gate.identity(),
    };
    let passed = |state: &ClaimFacts, subject: EvidenceSubject| {
        state
            .evidence
            .iter()
            .any(|e| e.subject == subject && e.accepted && e.producer == pinned)
    };
    assert!(passed(
        &before,
        EvidenceSubject::ShipCandidate(old.id.clone())
    ));

    // 模擬已有 ship candidate 的 claim 因不再就緒而離列，保留舊 evidence。
    let key = merge_queue::key_for(
        before.claim.repo.clone(),
        before.claim.target_branch.clone(),
    );
    merge_queue::apply_event(&db, &key, &MergeQueueEvent::ClaimNotReady(id.clone())).unwrap();
    assert!(facts::load_claim_facts(&db, &id)
        .unwrap()
        .merge_queue
        .position
        .is_none());
    let v2 = advance_gate(&alpha, &config, false);
    let second = common::worktree::checkout(&alpha);
    assert_eq!(
        facts::load_claim_facts(&db, &id).unwrap().gates,
        before.gates
    );
    tick(&alpha, &config, &instance);
    let synced = facts::load_claim_facts(&db, &id).unwrap();
    assert_eq!(synced.gate_sources[&gate.identity()], first);
    assert_eq!(synced.gate_sources[&v2.identity()], second);
    assert_eq!(synced.plan, before.plan);
    assert!(synced.decisions.is_empty());
    let mut daemon = common::daemon::spawn_daemon(&alpha, &config).unwrap();
    let after = wait_for_claim(&mut daemon, &db, &id, |view| {
        view.questions
            .iter()
            .any(|q| matches!(q,Question::FinalApproval(ship) if ship!=&old.id))
    });
    let new = after
        .ship_candidates
        .iter()
        .find(|s| s.expected_target.commit == second)
        .unwrap();
    assert_eq!(old.source, new.source);
    assert!(passed(
        &after,
        EvidenceSubject::ShipCandidate(new.id.clone())
    ));
    assert!(before.evidence.iter().all(|e| after.evidence.contains(e)));
    for (stage, count) in [("build", 1), ("unit-gate", 1), ("integration-gate", 2)] {
        assert_eq!(
            after
                .jobs
                .iter()
                .filter(|j| j.stage.as_ref() == stage)
                .count(),
            count,
            "{stage}"
        );
    }
    approve(&alpha, &config, &id, approval(&db, &id).unwrap());
    let done = wait_for_claim(&mut daemon, &db, &id, |view| view.closed);
    assert!(matches!(done.claim.closure, Some(Closure::Done(_))));
    drop(daemon);
    advance_gate(&alpha, &config, false);
    tick(&alpha, &config, &instance);
    assert_eq!(facts::load_claim_facts(&db, &id).unwrap().gates, done.gates);
}

#[test]
fn beta_merges_during_alpha_fetch_then_alpha_jobs_read_the_new_objects() {
    use std::os::unix::fs::PermissionsExt;
    use thala_domain::candidate::CandidateIdentity;

    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, _) = setup(&alpha);
    register_both(&mut config, &alpha, &beta);
    let db = common::launch::open_test_store(&alpha).unwrap();
    let a = submit(&db, &alpha, &config, &alpha, ALPHA).claim;
    let b = submit(&db, &alpha, &config, &beta, BETA).claim;

    let source = upstream(&alpha);
    fs::write(source.repo_dir.join("upstream.txt"), "alpha").unwrap();
    fs::write(
        source.repo_dir.join("expected.py"),
        "from pathlib import Path\nREPO = Path('upstream.txt').read_text()\n",
    )
    .unwrap();
    source.git_fixture(&["add", "."]).unwrap();
    source.git_fixture(&["commit", "-qm", "upstream"]).unwrap();
    let new = common::worktree::checkout(&source);

    let mut daemon = std::thread::scope(|scope| {
        // 只暫停同步 CLI 的 fetch，測試失敗時也會刪除暫存檔並釋放子程序。
        let hold = tempfile::NamedTempFile::new_in(alpha.root.path()).unwrap();
        let wrapper = hold.path().with_extension("sh");
        fs::write(
            &wrapper,
            r#"#!/bin/sh
for arg do
    if [ "$arg" = fetch ]; then
        touch "$0.started"
        while [ -f "${0%.sh}" ]; do sleep 0.05; done
    fi
done
exec git "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let mut cli = config.clone();
        cli.inherited_env
            .insert("THALA_GIT_BIN".into(), wrapper.to_str().unwrap().into());
        let source_path = source.repo_dir.to_str().unwrap();
        let deploy = &alpha;
        let sync = scope.spawn(move || {
            common::cli::run(deploy, &cli, &["sync-target", "--repo", ALPHA, source_path]).unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while !wrapper.with_extension("sh.started").exists() {
            if sync.is_finished() {
                panic!("未執行 fetch {:?}", sync.join().unwrap());
            }
            assert!(Instant::now() < deadline, "等待 fetch 逾時");
            std::thread::sleep(Duration::from_millis(25));
        }
        let mut daemon = common::daemon::spawn_daemon(&alpha, &config).unwrap();
        wait_for_claim(&mut daemon, &db, &b, awaiting_approval);
        approve(&alpha, &config, &b, approval(&db, &b).unwrap());
        let done = wait_for_claim(&mut daemon, &db, &b, |view| view.closed);
        let Some(Closure::Done(record)) = done.claim.closure else {
            panic!("beta 未合併");
        };
        assert_eq!(common::worktree::checkout(&beta), record.merge_commit);
        assert!(facts::load_jobs(&db, &a).unwrap().is_empty());
        assert!(!sync.is_finished());
        drop(hold);
        let output = sync.join().unwrap();
        assert!(output.status.success(), "{output:?}");
        daemon
    });
    let resumed = wait_for_claim(&mut daemon, &db, &a, awaiting_approval);
    assert!(
        matches!(&resumed.candidates[0].identity, CandidateIdentity::Git { base, .. } if base == &new)
    );
    assert!(resumed
        .jobs
        .iter()
        .any(|j| j.stage.as_ref() == "integration-gate"
            && matches!(j.state, JobState::Terminal { collected: true })));
}
