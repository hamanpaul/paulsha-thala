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
    ready: impl Fn(&ClaimFacts) -> bool,
) -> ClaimFacts {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let state = facts::load_claim_facts(db, id).unwrap();
        if ready(&state) {
            return state;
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

fn advance_gate(alpha: &TestRuntime, ship_required: bool) -> Gate {
    let path = alpha.repo_dir.join(".thala/gates/integration.json");
    let mut gate: Gate = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    gate.revision.0 += 1;
    gate.ship_required = ship_required;
    gate.implementation_paths
        .insert(gate.how_to_execute.clone());
    fs::write(&path, serde_json::to_vec(&gate).unwrap()).unwrap();
    alpha
        .git_fixture(&[
            "commit",
            "-qm",
            "gate",
            "--",
            ".thala/gates/integration.json",
        ])
        .unwrap();
    gate
}

#[test]
fn newer_ship_required_gate_triggers_planning_without_rewriting_pins() {
    let alpha = TestRuntime::new().unwrap();
    let (config, scenario) = setup(&alpha);
    let (db, id, instance) = submit_alpha(&alpha, &config, &scenario);
    tick(&alpha, &config, &instance);
    let v2 = advance_gate(&alpha, true);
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
    let before = wait_for_claim(&mut daemon, &db, &id, |s| {
        !s.evidence.is_empty() && approval(&db, &id).is_some()
    });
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
    let v2 = advance_gate(&alpha, false);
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
    let after = wait_for_claim(&mut daemon, &db, &id, |s| {
        s.ship_candidates.len() == 2
            && s.evidence.len() > before.evidence.len()
            && approval(&db, &id).is_some()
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
    let done = wait_for_claim(&mut daemon, &db, &id, |s| s.claim.closure.is_some());
    assert!(matches!(done.claim.closure, Some(Closure::Done(_))));
    drop(daemon);
    advance_gate(&alpha, false);
    tick(&alpha, &config, &instance);
    assert_eq!(facts::load_claim_facts(&db, &id).unwrap().gates, done.gates);
}
