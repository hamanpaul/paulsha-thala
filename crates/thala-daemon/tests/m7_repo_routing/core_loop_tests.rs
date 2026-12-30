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
fn m7_logs_only_new_or_changed_failures_across_ticks() {
    // 以同一個測試 binary 的 stderr 計算行數，避免把其他平行測試的訊息算進來。
    if std::env::var_os("THALA_TEST_REPO_LOGS").is_none() {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "core_loop::m7_repo_routing_tests::m7_logs_only_new_or_changed_failures_across_ticks", "--nocapture"])
            .env("THALA_TEST_REPO_LOGS", "1")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .output().unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        let count = |message: &str| log.lines().filter(|line| line.contains(message)).count();
        assert_eq!(
            [
                count("repo id wrong 不符"),
                count("repo id changed 不符"),
                count("repo=alpha 無法開啟 checkout"),
                count("claim m7-alpha 的目標未登記"),
                count("claim m7-alpha 無法載入 gate"),
                log.lines()
                    .filter(|line| line.starts_with(".thala/gates/bad.json"))
                    .count(),
            ],
            [2, 1, 2, 3, 2, 1],
            "{log}"
        );
        return;
    }
    let alpha = RepoFixture::init(false);
    let state = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let (registration, _, gate) = register(&db, "alpha", &alpha);
    let mut config =
        super::tests::m4_fixture_config(&state, &ClaimFactsBuilder::new("other").build());
    let mut git = GitCli::open(alpha.dir.path()).unwrap();
    let mut tips = TargetTipWatch::default();
    let mut tick = |config: &DaemonConfig, rounds| {
        for _ in 0..rounds {
            run_tick(
                &db,
                config,
                "m7-logs",
                JobIsolation::SameUidOptIn,
                &mut git,
                &mut tips,
            )
            .unwrap();
        }
    };
    config.repo_dir = registration.repo_dir.clone();
    config.repo_id = "wrong".into();
    tick(&config, 5);
    config.repo_id = "changed".into();
    tick(&config, 5);
    config.repo_id = "alpha".into();
    alpha.commit_file(".thala/gates/bad.json", b"{", "單一 repo 無效 gate");
    tick(&config, 5);
    config.repo_id = "wrong".into();
    tick(&config, 1);
    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = vec![registration.clone()];
    config.repos[0].target_branch = Some("other".into());
    tick(&config, 5);
    let mut repaired = gate;
    repaired.id = "bad".into();
    let path = ".thala/gates/bad.json";
    for _ in 0..2 {
        config.repos[0] = registration.clone();
        tick(&config, 5);
        alpha.commit_file(path, &serde_json::to_vec(&repaired).unwrap(), "修好 gate");
        tick(&config, 1);
        config.repos[0].repo_dir = alpha
            .dir
            .path()
            .join("missing")
            .to_string_lossy()
            .into_owned();
        tick(&config, 5);
        config.repos[0] = registration.clone();
        tick(&config, 1);
        alpha.commit_file(path, b"{", "再次破壞 gate");
    }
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

#[cfg(unix)]
#[test]
fn broken_alpha_candidate_ref_does_not_block_beta_planner_adoption_after_cleanup() {
    use thala_domain::candidate::{Candidate, CandidateOrigin, Lineage};

    let (mut beta, db, facts, plan, mut config) =
        super::m5_plan_review_tests::fixture_with(false, |facts| facts.claim.repo = "beta".into());
    let alpha = RepoFixture::init(false);
    let base = alpha.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let (a, first, _) = register(&db, "alpha", &alpha);
    let source = alpha.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let candidate = Candidate::new(
        first.clone(),
        alpha
            .cli
            .candidate_identity_of(&first, &source, &base)
            .unwrap(),
        1,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    write::insert_candidate(&db, &candidate).unwrap();
    // 保留合法的 candidate 綁定，只有 alpha 的未完成操作序號損壞。
    db.execute(
        "INSERT INTO git_operations
         (operation_id, claim_id, kind, expected_source_commit, expected_result_kind,
          expected_result_id, candidate_id, requested_seq)
         SELECT 'broken', claim_id, 'create_candidate_ref', ?1, 'result_tree', tree_id,
                candidate_id, -1 FROM candidates WHERE claim_id = ?2",
        [source.as_ref(), first.as_ref()],
    )
    .unwrap();
    assert!(load_claim_facts(&db, &first)
        .unwrap_err()
        .to_string()
        .contains("-1"));
    sync_target_tip(
        &db,
        &beta.cli,
        &facts.claim,
        unix_now(),
        &mut TargetTipWatch::default(),
    )
    .unwrap();
    assert!(load_claim_facts(&db, &facts.claim.id)
        .unwrap()
        .plan
        .is_none());
    // 強制第一輪 process_claim 寫入失敗並留下診斷。只有清理後的重試能採納。
    db.execute_batch(
        "CREATE TEMP TRIGGER interrupt_first_adoption BEFORE INSERT ON plans
         WHEN NOT EXISTS (SELECT 1 FROM derived_views WHERE claim_id = NEW.claim_id)
         BEGIN SELECT RAISE(ABORT, 'interrupted adoption'); END;",
    )
    .unwrap();
    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = vec![
        a,
        RepoRegistrationRecord {
            repo_id: "beta".into(),
            repo_dir: beta.dir.path().to_string_lossy().into_owned(),
            target_branch: Some("main".into()),
            forge: None,
        },
    ];
    run_tick(
        &db,
        &config,
        "r44-runtime",
        JobIsolation::SameUidOptIn,
        &mut beta.cli,
        &mut TargetTipWatch::default(),
    )
    .unwrap();
    let interrupted: bool = db.query_row(
        "SELECT view_json LIKE '%planner_adoption_failed%' FROM derived_views WHERE claim_id = ?1",
        [facts.claim.id.as_ref()],
        |row| row.get(0),
    ).unwrap();
    assert!(interrupted, "必須走到清理之後的採納重試");
    let recovered = load_claim_facts(&db, &facts.claim.id).unwrap();
    assert_eq!(recovered.plan, Some(plan));
    assert!(recovered.decisions.iter().any(|decision| matches!(
        decision.kind,
        thala_domain::decision::DecisionKind::PlanAdopted { .. }
    )));
    assert!(load_claim_facts(&db, &first).is_err());
}
