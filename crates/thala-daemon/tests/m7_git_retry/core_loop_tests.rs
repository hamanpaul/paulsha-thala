//! 核准 plan 且通過審查的 claim 在 Git 暫時無法啟動時不得重做已完成的 stage。

use super::m5_exit_p9_tests::{p9_ship_fixture, RUNTIME};
use super::tests::m4_fixture_config;
use super::*;

#[test]
fn m7_git_spawn_failure_preserves_approved_plan_and_pending_gate() {
    let (mut fixture, connection, initial, form) = p9_ship_fixture();
    let config = m4_fixture_config(&fixture, &initial);
    let claim = &initial.claim.id;
    run_git_operation(&connection, &mut fixture.cli, &initial, &form).unwrap();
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
    let git_bin = std::mem::replace(
        &mut fixture.cli.git_bin,
        fixture.dir.path().join("unavailable-git"),
    );
    for _ in 0..3 {
        tick(&mut fixture.cli);
    }
    assert_eq!(attempts(), before);
    fixture.cli.git_bin = git_bin;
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
