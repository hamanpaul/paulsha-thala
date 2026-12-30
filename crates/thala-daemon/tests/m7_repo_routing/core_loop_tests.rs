use super::*;
use crate::config::RepoRegistrationRecord;
use thala_domain::ids::{ClaimId, RepoId};
use thala_git::fixture::RepoFixture;
use thala_store::{facts::load_claim_facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

fn register(
    db: &Connection,
    repo: &str,
    git: &RepoFixture,
) -> (RepoRegistrationRecord, ClaimId, Gate) {
    let mut seed = ClaimFactsBuilder::new(&format!("m7-{repo}")).build();
    seed.claim.repo = RepoId::from(repo);
    write::insert_spec(db, &seed.spec).unwrap();
    write::insert_workflow(db, &seed.workflow).unwrap();
    write::insert_claim_with_authorization_for_fixture(db, &seed.claim, &seed.authorization, None)
        .unwrap();
    write::insert_plan(db, seed.plan.as_ref().unwrap()).unwrap();
    write::insert_snapshot_if_changed(
        db,
        SnapshotKind::SkillList,
        seed.snapshots[&SnapshotKind::SkillList].body.clone(),
        1,
    )
    .unwrap();
    // 模擬上次成功盤點，讓暫時讀不到 checkout 時仍能檢視既有 facts。
    write::insert_snapshot_if_changed(
        db,
        SnapshotKind::GitTargetTip,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: seed.claim.repo.clone(),
            branch: seed.claim.target_branch.clone(),
            commit: git.cli.resolve_ref("refs/heads/main").unwrap().unwrap(),
        }),
        1,
    )
    .unwrap();
    let mut gate = seed.gates.remove(0);
    gate.how_to_execute = format!("check-{repo}");
    gate.validate().unwrap();
    git.commit_file(
        &format!(".thala/gates/{}.json", gate.id),
        &serde_json::to_vec(&gate).unwrap(),
        "此 repo 的 gate",
    );
    (
        RepoRegistrationRecord {
            repo_id: repo.to_owned(),
            repo_dir: git.dir.path().to_string_lossy().into_owned(),
            target_branch: Some(seed.claim.target_branch.to_string()),
            forge: None,
        },
        seed.claim.id,
        gate,
    )
}

#[test]
fn same_gate_revision_and_branch_use_each_checkout_and_recover_independently() {
    let alpha = RepoFixture::init(false);
    let beta = RepoFixture::init(false);
    let mut unrelated = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let (a, first, gate_a) = register(&db, "alpha", &alpha);
    let (b, second, gate_b) = register(&db, "beta", &beta);
    assert_eq!(gate_a.id, gate_b.id);
    assert_eq!(gate_a.revision, gate_b.revision);
    assert_ne!(gate_a, gate_b);
    let mut config =
        super::tests::m4_fixture_config(&unrelated, &ClaimFactsBuilder::new("other").build());
    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = vec![b, a];
    let mut tips = TargetTipWatch::default();
    let mut tick = |config: &DaemonConfig| {
        run_tick(
            &db,
            config,
            "m7-routing",
            JobIsolation::SameUidOptIn,
            &mut unrelated.cli,
            &mut tips,
        )
        .unwrap();
    };
    let beta_path = std::mem::replace(
        &mut config.repos[0].repo_dir,
        beta.dir
            .path()
            .join("missing")
            .to_string_lossy()
            .into_owned(),
    );
    tick(&config);
    let facts_a = load_claim_facts(&db, &first).unwrap();
    assert_eq!(facts_a.gates, vec![gate_a.clone()]);
    assert_eq!(
        facts_a.merge_queue.current_tip,
        alpha.cli.resolve_ref("refs/heads/main").unwrap().unwrap()
    );
    assert!(load_claim_facts(&db, &second).unwrap().gates.is_empty());
    config.repos[0].repo_dir = beta_path;
    tick(&config);
    let facts_b = load_claim_facts(&db, &second).unwrap();
    assert_eq!(facts_b.gates, vec![gate_b]);
    assert_eq!(
        facts_b.merge_queue.current_tip,
        beta.cli.resolve_ref("refs/heads/main").unwrap().unwrap()
    );
    assert_ne!(
        facts_a.merge_queue.current_tip,
        facts_b.merge_queue.current_tip
    );
    assert_eq!(
        facts_a.gate_sources.values().next(),
        Some(&facts_a.merge_queue.current_tip)
    );
    assert_eq!(
        facts_b.gate_sources.values().next(),
        Some(&facts_b.merge_queue.current_tip)
    );
    let advanced = beta.commit_file("after", b"only beta", "推進 beta");
    config.repos[1].target_branch = Some("other".into());
    alpha.commit_file("paused", b"not registered", "未登記的分支");
    tick(&config);
    assert_eq!(
        load_claim_facts(&db, &first)
            .unwrap()
            .merge_queue
            .current_tip,
        facts_a.merge_queue.current_tip
    );
    assert_eq!(
        load_claim_facts(&db, &second)
            .unwrap()
            .merge_queue
            .current_tip,
        advanced
    );
}

#[test]
fn a_bad_gate_or_conflicting_revision_defers_only_its_repo() {
    let alpha = RepoFixture::init(false);
    let beta = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let (_, first, original) = register(&db, "alpha", &alpha);
    let (_, second, other) = register(&db, "beta", &beta);
    bootstrap_gates(&db, &alpha.cli, &first, true).unwrap();
    let path = format!(".thala/gates/{}.json", original.id);
    alpha.commit_file(&path, b"{", "語法錯誤");
    assert!(bootstrap_gates(&db, &alpha.cli, &first, true).is_err());
    alpha.commit_file(&path, &serde_json::to_vec(&other).unwrap(), "同版不同內容");
    assert!(bootstrap_gates(&db, &alpha.cli, &first, true).is_err());
    assert_eq!(
        load_claim_facts(&db, &first).unwrap().gates,
        vec![original.clone()]
    );
    bootstrap_gates(&db, &beta.cli, &second, true).unwrap();
    assert_eq!(load_claim_facts(&db, &second).unwrap().gates, vec![other]);
    let mut next = original;
    next.revision.0 += 1;
    alpha.commit_file(&path, &serde_json::to_vec(&next).unwrap(), "合法的新版本");
    bootstrap_gates(&db, &alpha.cli, &first, true).unwrap();
    assert!(load_claim_facts(&db, &first).unwrap().gates.contains(&next));
}
