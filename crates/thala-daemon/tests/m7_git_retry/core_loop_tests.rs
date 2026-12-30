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
