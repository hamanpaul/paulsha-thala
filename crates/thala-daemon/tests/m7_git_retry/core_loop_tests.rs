//! 核准 plan 且通過審查的 claim 在 Git 暫時無法啟動時不得重做已完成的 stage。

use super::m5_exit_p9_tests::{p9_ship_fixture, RUNTIME};
use super::tests::m4_fixture_config;
use super::*;

#[test]
fn m7_git_spawn_failure_preserves_approved_plan_and_pending_gate() {
    let (mut fixture, connection, initial, _) = p9_ship_fixture();
    let config = m4_fixture_config(&fixture, &initial);
    let claim = &initial.claim.id;
    thala_store::write::adopt_plan_with_review(
        &connection,
        initial.plan.as_ref().unwrap(),
        &thala_domain::ids::DecisionId::from("m7-accepted-plan"),
        None,
        initial.authorization_latest_version,
        &|source| source == &initial.merge_queue.current_tip,
    )
    .unwrap();
    let mut watch = TargetTipWatch::default();
    let mut tick = |git: &mut GitCli| {
        run_tick(
            &connection,
            &config,
            RUNTIME,
            JobIsolation::UidSeparated,
            git,
            &mut watch,
        )
        .unwrap();
    };
    let attempts = || {
        thala_store::facts::load_jobs(&connection, claim)
            .unwrap()
            .into_iter()
            .map(|job| (job.stage, job.r#ref.attempt, job.current, job.state))
            .collect::<Vec<_>>()
    };
    let mut unavailable = fixture.cli.clone();
    unavailable.git_bin = fixture.dir.path().join("unavailable-git");
    // 已通過審查、輪到組 ship candidate。Git 無法啟動時，不能派 planner。
    let reviewed = attempts();
    for _ in 0..3 {
        tick(&mut unavailable);
    }
    assert_eq!(attempts(), reviewed);
    // 保留相同的 store，下一輪應完成原訂的 git 操作，再下一輪才派 gate。
    tick(&mut fixture.cli);
    assert_eq!(
        thala_store::facts::load_claim_facts(&connection, claim)
            .unwrap()
            .ship_candidates
            .len(),
        1
    );
    tick(&mut fixture.cli);
    let before = attempts();
    assert!(
        before.iter().any(
            |(stage, _, current, state)| stage.as_ref() == "integration-gate"
                && *current
                && matches!(state, JobState::Ready)
        ),
        "{before:#?}"
    );
    // 已有 gate 預留時再度失敗，恢復後也要留在同一次 attempt。
    for _ in 0..3 {
        tick(&mut unavailable);
    }
    assert_eq!(attempts(), before);
    tick(&mut fixture.cli);
    assert_eq!(attempts(), before);
}

/// 未啟動就被取代的 Ready 會占用 attempt 編號，沒有失敗結果可扣重試次數。
#[test]
fn m7_superseded_unlaunched_gate_does_not_count_toward_retry_limit() {
    let (mut fixture, connection, initial, form) =
        super::m5_exit_p9_tests::p9_ship_fixture_with(|facts| {
            facts.authorization.retry_limit = 1;
        });
    let config = m4_fixture_config(&fixture, &initial);
    run_git_operation(&connection, &mut fixture.cli, &initial, &form).unwrap();
    let claim = &initial.claim.id;
    let mut watch = TargetTipWatch::default();
    let mut tick = || {
        run_tick(
            &connection,
            &config,
            RUNTIME,
            JobIsolation::UidSeparated,
            &mut fixture.cli,
            &mut watch,
        )
        .unwrap();
        thala_store::facts::load_jobs(&connection, claim)
            .unwrap()
            .into_iter()
            .find(|job| {
                job.stage.as_ref() == "integration-gate"
                    && job.current
                    && matches!(job.state, JobState::Ready)
            })
            .expect("未達重試上限，應可派 integration gate")
    };
    let first = tick();
    assert_eq!(first.r#ref.attempt, 1);
    assert!(first.last_runtime_envelope.is_none());
    thala_store::write::supersede_ready_job(&connection, &first.r#ref, unix_now()).unwrap();
    let second = tick();
    assert_eq!(second.r#ref.attempt, 2);
    let facts = thala_store::facts::load_claim_facts(&connection, claim).unwrap();
    let Derivation::Continue(step) =
        derive_core_step(&facts, &mut fixture.cli, &config.harness_tables)
    else {
        panic!("尚未完成 integration gate");
    };
    assert!(!step
        .trace
        .reconciled
        .retry_counts
        .contains_key(&first.stage));
}

/// 查詢有正常完成且來源確實不在目標分支上時，照常依 PlanInvalid 重派 planner。
#[test]
fn m7_gate_source_outside_target_history_still_requires_planning() {
    let (mut fixture, connection, mut facts, form) = p9_ship_fixture();
    let config = m4_fixture_config(&fixture, &facts);
    let GitOperationIntent::FormShipCandidate { source_commit, .. } = form else {
        unreachable!();
    };
    *facts.gate_sources.values_mut().next().unwrap() = source_commit;
    let Derivation::Continue(step) =
        derive_core_step_for_tick(&connection, &facts, &mut fixture.cli, &config, unix_now())
            .unwrap()
    else {
        panic!("來源不在目標分支上時不能結案");
    };
    assert!(
        step.actions().iter().any(|action| {
            matches!(action, NextAction::ReadyJob(ready) if ready.stage.as_ref() == "planning")
        }),
        "{step:#?}"
    );
}

/// 前兩次查詢實際成功，直到試合併才無法啟動 Git。整輪推導不得寫入任何決定。
#[cfg(unix)]
#[test]
fn m7_merge_preview_spawn_failure_after_successful_queries_aborts_claim_without_writes() {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, connection, initial, _) = p9_ship_fixture();
    let config = m4_fixture_config(&fixture, &initial);
    let claim = &initial.claim.id;
    thala_store::write::adopt_plan_with_review(
        &connection,
        initial.plan.as_ref().unwrap(),
        &thala_domain::ids::DecisionId::from("m7-accepted-plan"),
        None,
        initial.authorization_latest_version,
        &|source| source == &initial.merge_queue.current_tip,
    )
    .unwrap();
    // main 前進後，Core 要用 source 的 commit 試合併才能決定是否 resync。
    fixture.commit_file("target.txt", b"target\n", "advance main");
    let directory = tempfile::tempdir().unwrap();
    let mut git = fixture.cli.clone();
    git.git_bin = directory.path().join("git-wrapper");
    std::fs::write(
        &git.git_bin,
        r#"#!/bin/sh
git "$@" || exit $?
echo "$*" >> "$0.log"
case " $* " in
  *" patch-id --stable "*) rm "$0" ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&git.git_bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let changes = || {
        connection
            .query_row("SELECT total_changes()", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = changes();
    let result = process_claim(
        &connection,
        &config,
        RUNTIME,
        JobIsolation::UidSeparated,
        &mut git,
        claim,
        unix_now(),
    );
    let trace = std::fs::read_to_string(git.git_bin.with_extension("log")).unwrap();
    assert!(trace.contains("refs/heads/main"), "{trace}");
    assert!(trace.contains("merge-base --is-ancestor"), "{trace}");
    assert!(!git.git_bin.exists(), "{trace}");
    assert_eq!(changes(), before, "{trace}\n{result:?}");
    let error = result.unwrap_err();
    assert!(error.to_string().contains("merge-tree"), "{trace}\n{error}");
}

/// v0.0.3 直接把 tip 與 contains 交給 GitHistoryPort。對照完整推導，並固定其重派 planner 的結果。
fn assert_missing_gate_input_replans(
    fixture: &mut thala_git::fixture::RepoFixture,
    connection: &Connection,
    facts: &ClaimFacts,
) {
    let config = m4_fixture_config(fixture, facts);
    let expected = derive_core_step_with_history(facts, &fixture.cli, &config.harness_tables);
    let Derivation::Continue(step) = &expected else {
        panic!("gate 來源已失效，應重新規劃");
    };
    assert!(
        step.actions().iter().any(|action| {
            matches!(action, NextAction::ReadyJob(ready) if ready.stage.as_ref() == "planning")
        }),
        "{step:#?}"
    );
    let actual =
        derive_core_step_for_tick(connection, facts, &mut fixture.cli, &config, unix_now())
            .expect("已確認不存在的 gate 來源或目標分支不是 Git 查詢失敗");
    assert_eq!(actual, expected);
}

#[test]
fn m7_missing_gate_source_commit_replans_like_v0_0_3() {
    let (mut fixture, connection, mut facts, _) = p9_ship_fixture();
    let stale = fixture.commit_file("removed.txt", b"gone\n", "removed gate source");
    fixture.branch("main", &facts.merge_queue.current_tip);
    fixture.gc_prune_now();
    let object = fixture
        .cli
        .run_with_timeout_env(
            ["cat-file", "-e", stale.as_ref()],
            Duration::from_secs(10),
            &[],
            false,
        )
        .unwrap();
    assert_eq!(object.status.code(), Some(1));
    *facts.gate_sources.values_mut().next().unwrap() = stale;
    assert_missing_gate_input_replans(&mut fixture, &connection, &facts);
}

#[test]
fn m7_missing_target_branch_replans_like_v0_0_3() {
    let (mut fixture, connection, facts, _) = p9_ship_fixture();
    fixture
        .cli
        .run_with_timeout(
            [
                "update-ref",
                "-d",
                "refs/heads/main",
                facts.merge_queue.current_tip.as_ref(),
            ],
            Duration::from_secs(10),
        )
        .unwrap();
    assert_eq!(fixture.cli.resolve_ref("refs/heads/main").unwrap(), None);
    assert_missing_gate_input_replans(&mut fixture, &connection, &facts);
}

#[test]
fn m7_resolution_binary_diff_requires_approval_without_aborting_query() {
    use thala_domain::ports::GitHistoryPort;
    let (fixture, connection, facts, _) = p9_ship_fixture();
    let before = fixture.commit_file("conflict.bin", &[0, 1], "before");
    let after = fixture.commit_file("conflict.bin", &[0, 2], "after");
    let auto_merge = fixture.cli.tree_of(&before).unwrap();
    let resolved = fixture.cli.tree_of(&after).unwrap();
    let history = ConflictPreviewHistory::new(&facts, &fixture.cli, Some(&connection));
    let error = history
        .resolution_diff_checked(&auto_merge, &resolved)
        .unwrap_err();
    assert!(error.contains("Binary files"), "{error}");
    history.check_queries().unwrap();
}

#[test]
fn m7_resolution_missing_tree_requires_approval_without_aborting_query() {
    use thala_domain::{ids::TreeId, ports::GitHistoryPort};
    let (fixture, connection, facts, _) = p9_ship_fixture();
    let tree = fixture.cli.tree_of(&facts.merge_queue.current_tip).unwrap();
    let missing = TreeId::from("5".repeat(tree.as_ref().len()));
    let history = ConflictPreviewHistory::new(&facts, &fixture.cli, Some(&connection));
    for (auto_merge, resolved) in [(&missing, &tree), (&tree, &missing)] {
        assert!(history
            .resolution_diff_checked(auto_merge, resolved)
            .is_err());
        history.check_queries().unwrap();
    }
}

#[test]
fn m7_resolution_git_spawn_failure_aborts_query() {
    use thala_domain::ports::GitHistoryPort;
    let (mut fixture, connection, facts, form) = p9_ship_fixture();
    let GitOperationIntent::FormShipCandidate {
        source_commit,
        target,
        ..
    } = form
    else {
        unreachable!();
    };
    let auto_merge = fixture.cli.tree_of(&target.commit).unwrap();
    let resolved = fixture.cli.tree_of(&source_commit).unwrap();
    fixture.cli.git_bin = fixture.dir.path().join("missing-git");
    let history = ConflictPreviewHistory::new(&facts, &fixture.cli, Some(&connection));
    assert!(history
        .resolution_diff_checked(&auto_merge, &resolved)
        .is_err());
    assert!(history.check_queries().is_err());
}
