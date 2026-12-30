//! 多個 repo 共用同一個 SQLite 時，只採信各自的 gate 定義與來源。
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::evidence::EvidenceProducer;
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateRecord};
use thala_domain::ids::{CommitId, DecisionId, EvidenceId, GateId, RepoId, Seq};
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_store::connection::{open_in_memory, open_path, Connection, StoreError};
use thala_store::{facts::load_claim_facts, write};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn add_claim(db: &Connection, name: &str, repo: &str) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new(name).build();
    facts.claim.repo = RepoId::from(repo);
    write::insert_spec(db, &facts.spec).unwrap();
    write::insert_workflow(db, &facts.workflow).unwrap();
    write::insert_claim_with_authorization_for_fixture(
        db,
        &facts.claim,
        &facts.authorization,
        None,
    )
    .unwrap();
    write::insert_plan(db, facts.plan.as_ref().unwrap()).unwrap();
    write::insert_snapshot_if_changed(
        db,
        SnapshotKind::SkillList,
        facts.snapshots[&SnapshotKind::SkillList].body.clone(),
        1,
    )
    .unwrap();
    write::insert_snapshot_if_changed(
        db,
        SnapshotKind::GitTargetTip,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from(format!("tip-{name}")),
        }),
        1,
    )
    .unwrap();
    load_claim_facts(db, &facts.claim.id).unwrap()
}

fn record(gate: Gate, source: &str, seq: u64) -> GateRecord {
    GateRecord {
        content_digest: Digest::of(&gate),
        source_commit: CommitId::from(source),
        created_seq: Seq(seq),
        gate,
    }
}

#[test]
fn adding_a_second_repo_does_not_grant_it_legacy_gates() {
    let db = open_in_memory().unwrap();
    // 部署可以先有其他紀錄。測試工具建立的 gate 不得早於第一張 claim。
    write::advance_sequence_to(&db, Seq(4)).unwrap();
    let seed = write_claim_facts_fixture(&db, &ClaimFactsBuilder::scenario_a()).unwrap();
    let before = load_claim_facts(&db, &seed.claim.id).unwrap();
    let digests = || {
        db.prepare("SELECT gate_id, revision, content_digest FROM gates ORDER BY gate_id, revision")
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let legacy = digests();
    assert_eq!(legacy.len(), before.gates.len());
    assert!(!legacy.is_empty());
    for (gate, (id, revision, digest)) in before.gates.iter().zip(&legacy) {
        assert_eq!(id, gate.id.as_ref());
        assert_eq!(*revision, gate.revision.0);
        assert_eq!(*digest, Digest::of(gate).to_string());
    }
    let other = add_claim(&db, "beta", "repo/other");
    assert!(other.gates.is_empty(), "另一個 repo 讀到了舊 gate");
    assert!(other.gate_sources.is_empty());
    for gate in &before.gates {
        let same = record(gate.clone(), "later-tip", 200);
        write::insert_repo_gate(&db, &before.claim.repo, &same).unwrap();
        let mut changed = gate.clone();
        changed.how_to_execute.push_str(" --changed");
        assert!(write::insert_repo_gate(
            &db,
            &before.claim.repo,
            &record(changed, "later-tip", 201)
        )
        .is_err());
    }
    assert_eq!(digests(), legacy, "重送不得覆蓋、複製或重算舊 gate");
    let mut beta = before.gates[0].clone();
    beta.how_to_execute = "python -m pytest".into();
    write::insert_repo_gate(
        &db,
        &other.claim.repo,
        &record(beta.clone(), "tip-beta", 202),
    )
    .unwrap();
    assert_eq!(
        load_claim_facts(&db, &other.claim.id).unwrap().gates,
        vec![beta]
    );
    let after = load_claim_facts(&db, &before.claim.id).unwrap();
    assert_eq!(after.gates, before.gates);
    assert_eq!(after.gate_sources, before.gate_sources);
}

#[test]
fn same_gate_revision_is_independent_across_repos_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("gates.db");
    let db = open_path(&path).unwrap();
    let alpha = add_claim(&db, "alpha", "team");
    let beta = add_claim(&db, "beta", "team/app");
    let template = ClaimFactsBuilder::new("template").build();
    for (facts, command, seq) in [
        (&alpha, "cargo test", 101),
        (&beta, "python -m pytest", 111),
    ] {
        for (i, mut gate) in template.gates.clone().into_iter().enumerate() {
            gate.how_to_execute = command.into();
            let row = record(gate, facts.merge_queue.current_tip.as_ref(), seq + i as u64);
            write::insert_repo_gate(&db, &facts.claim.repo, &row).unwrap();
            write::insert_repo_gate(&db, &facts.claim.repo, &row).unwrap();
        }
    }
    assert!(thala_store::facts::witness_check(&db).unwrap().is_empty());
    drop(db);

    let db = open_path(&path).unwrap();
    for (facts, other, command, seq) in [
        (&alpha, &beta, "cargo test", 201),
        (&beta, &alpha, "python -m pytest", 202),
    ] {
        let loaded = load_claim_facts(&db, &facts.claim.id).unwrap();
        assert_eq!(loaded.gates.len(), template.gates.len());
        for gate in &loaded.gates {
            assert_eq!(gate.how_to_execute, command);
            assert!(template
                .gates
                .iter()
                .any(|original| original.identity() == gate.identity()));
            assert_eq!(
                loaded.gate_sources[&gate.identity()],
                facts.merge_queue.current_tip
            );
        }
        let plan = facts.plan.as_ref().unwrap();
        let decision = Decision {
            id: DecisionId::from(format!("decision-{seq}")),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: plan.id.clone(),
                revision: plan.revision,
                plan_review: None,
            },
            seq: Seq(seq),
        };
        write::insert_decision(&db, &decision).unwrap();
        let adopt = |source: &CommitId| {
            write::adopt_plan(&db, &plan.id, plan.revision, &decision.id, &|commit| {
                commit == source
            })
        };
        assert!(matches!(adopt(&other.merge_queue.current_tip),
            Err(StoreError::InvalidData(reason)) if reason.contains("GateSourceNotOnTarget")));
        adopt(&facts.merge_queue.current_tip).unwrap();
    }
    let unknown = add_claim(&db, "other", "team/apps");
    assert!(unknown.gates.is_empty() && unknown.gate_sources.is_empty());
    // 模擬一邊的紀錄毀損，故障範圍只及該 repo。
    db.execute_batch(
        "CREATE TEMP TABLE gates AS SELECT * FROM main.gates;
         UPDATE gates SET content_digest = 'bad' WHERE source_commit = 'tip-beta';",
    )
    .unwrap();
    assert!(load_claim_facts(&db, &beta.claim.id).is_err());
    assert_eq!(
        load_claim_facts(&db, &alpha.claim.id).unwrap().gates.len(),
        2
    );
}

#[test]
fn plan_adoption_checks_the_claim_authorization_and_its_repo_gate_together() {
    let db = open_in_memory().unwrap();
    let alpha = add_claim(&db, "alpha", "team");
    let beta = add_claim(&db, "beta", "team/app");
    let template = ClaimFactsBuilder::new("template").build();
    for (facts, seq) in [(&alpha, 101), (&beta, 111)] {
        for (i, gate) in template.gates.iter().enumerate() {
            let row = record(
                gate.clone(),
                facts.merge_queue.current_tip.as_ref(),
                seq + i as u64,
            );
            write::insert_repo_gate(&db, &facts.claim.repo, &row).unwrap();
        }
    }
    // 只有 alpha 的授權升版，兩個 repo 則有同名同版、來源不同的 gate。
    let mut revised = alpha.authorization.clone();
    revised.version += 1;
    write::insert_authorization(&db, &alpha.claim.id, &revised).unwrap();
    let alpha = load_claim_facts(&db, &alpha.claim.id).unwrap();
    assert_ne!(
        alpha.authorization_latest_version,
        beta.authorization_latest_version
    );
    for (facts, other) in [(&alpha, &beta), (&beta, &alpha)] {
        let decision = DecisionId::from(format!("adopt-{}", facts.claim.id));
        let adopt = |version, source: &CommitId| {
            write::adopt_plan_with_review(
                &db,
                facts.plan.as_ref().unwrap(),
                &decision,
                None,
                version,
                &|commit| commit == source,
            )
        };
        let version = facts.authorization_latest_version;
        let tip = &facts.merge_queue.current_tip;
        assert!(matches!(adopt(other.authorization_latest_version, tip),
            Err(StoreError::InvalidData(reason)) if reason.contains("授權已變更")));
        assert!(matches!(adopt(version, &other.merge_queue.current_tip),
            Err(StoreError::InvalidData(reason)) if reason.contains("GateSourceNotOnTarget")));
        adopt(version, tip).unwrap();
    }
}

#[test]
fn evidence_cannot_borrow_a_foreign_gate_or_its_surface_contract() {
    use thala_domain::candidate::Surface;
    let db = open_in_memory().unwrap();
    let alpha = write_claim_facts_fixture(&db, &ClaimFactsBuilder::scenario_a()).unwrap();
    let beta = add_claim(&db, "beta", "team/app");
    let mut evidence = alpha.evidence[0].clone();
    let mut gate = alpha
        .gates
        .iter()
        .find(|g| g.id.as_ref() == "unit")
        .unwrap()
        .clone();
    gate.id = GateId::from("shared");
    write::insert_repo_gate(
        &db,
        &beta.claim.repo,
        &record(gate.clone(), "tip-beta", 200),
    )
    .unwrap();
    evidence.id = EvidenceId::from("evidence-shared");
    evidence.producer = EvidenceProducer::Gate {
        identity: gate.identity(),
    };
    evidence.accepted = false;
    write::insert_evidence(&db, &evidence).unwrap();
    assert!(matches!(write::accept_evidence(&db, &evidence.id),
        Err(StoreError::InvalidData(reason)) if reason.contains("gate identity 不在權威 gate 清單")));
    gate.evidence_surfaces.insert(Surface::IntegrationTree);
    write::insert_repo_gate(&db, &alpha.claim.repo, &record(gate, "T0", 201)).unwrap();
    assert!(matches!(write::accept_evidence(&db, &evidence.id),
        Err(StoreError::InvalidData(reason)) if reason.contains("缺少 gate 宣告的 surface")));
}

#[test]
fn ambiguous_legacy_gates_are_not_assigned_to_either_repo() {
    let db = open_in_memory().unwrap();
    let alpha = write_claim_facts_fixture(&db, &ClaimFactsBuilder::scenario_a()).unwrap();
    let beta = add_claim(&db, "beta", "team/app");
    let mut gate = alpha.gates[0].clone();
    gate.id = GateId::from("unscoped");
    assert!(write::insert_gate(&db, &record(gate, "tip-beta", 200)).is_err());
    // 舊版若在多個 repo 已有 claim 時寫入全域 gate，無法安全決定它屬於誰。
    db.execute_batch(
        "CREATE TEMP TABLE gates AS SELECT * FROM main.gates;
         UPDATE gates SET created_seq = 201;",
    )
    .unwrap();
    for claim in [&alpha.claim.id, &beta.claim.id] {
        assert!(matches!(load_claim_facts(&db, claim),
            Err(StoreError::InvalidData(reason)) if reason.contains("舊 gate 對應多個 repo")));
    }
}

#[test]
fn legacy_inserts_still_work_with_multiple_claims_in_one_repo() {
    let db = open_in_memory().unwrap();
    let first = add_claim(&db, "one", "team/app");
    let second = add_claim(&db, "two", "team/app");
    let gate = ClaimFactsBuilder::new("template").build().gates.remove(0);
    write::insert_gate(&db, &record(gate.clone(), "tip-one", 101)).unwrap();
    let mut next = gate.clone();
    next.revision.0 += 1;
    write::insert_repo_gate(
        &db,
        &first.claim.repo,
        &record(next.clone(), "tip-two", 102),
    )
    .unwrap();
    for claim in [&first.claim.id, &second.claim.id] {
        let loaded = load_claim_facts(&db, claim).unwrap();
        assert_eq!(loaded.gates, [gate.clone(), next.clone()]);
    }
}

#[test]
fn fixture_writer_preserves_the_gate_owner_when_another_repo_is_present() {
    let db = open_in_memory().unwrap();
    let other = add_claim(&db, "other", "team/elsewhere");
    let seed = ClaimFactsBuilder::new("later").build();
    let restored = write_claim_facts_fixture(&db, &seed).unwrap();
    let stored = load_claim_facts(&db, &restored.claim.id).unwrap();
    assert!(!stored.gates.is_empty());
    assert_eq!(stored.gate_sources, seed.gate_sources);
    assert!(load_claim_facts(&db, &other.claim.id)
        .unwrap()
        .gates
        .is_empty());
}
