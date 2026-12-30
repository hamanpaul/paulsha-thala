//! 多個 repo 共用同一個 SQLite 時，只採信各自的 gate 定義與來源。
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateRecord};
use thala_domain::ids::{CommitId, RepoId, Seq};
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_store::connection::{open_in_memory, Connection};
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
    let after = load_claim_facts(&db, &before.claim.id).unwrap();
    assert_eq!(after.gates, before.gates);
    assert_eq!(after.gate_sources, before.gate_sources);
}
