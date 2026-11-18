//! M5 出關整合修正包 P10b（sol 審查 F）：等待 `RunningJob` 的出口。
//!
//! P9 之後，integration Fail 分支在 builder 仍是 current＋Launched 時一律 `AlreadyRunning`，而
//! `apply_authorization` 在重試上限檢查之前就保留等待。逾時只寫取消請求（Timeout 不清除 current），
//! 取消無法確認 process tree 結束、或 harvest 持續失敗時，claim 會永遠等待，即使 build 重試已耗盡。
//! domain 的 facts 沒有時間，也沒有取消請求，所以出口放在 daemon 的 tick 推導
//! （`derive_core_step_for_tick`）：等待的 job 超過 job 逾時＋kill 寬限＋
//! `STALLED_RUNNING_JOB_GRACE_SECS` 仍未收取、且該 stage 重試數已達上限時，以「該 job 不再是 current」
//! 重新推導，照原本的 `RetryExhausted` 進入阻塞。重試未達上限時維持等待，不派 successor。
//!
//! 本檔是 `core_loop.rs` 檔尾 `m5_exit_p10b_tests` 子模組的本體（以 `#[path]` 掛入），沿用
//! `m5_exit_p9_tests` 的 fixture。

use super::m5_exit_p9_tests::{
    build_attempts, integration_failed_ship, p9_ship_fixture, p9_ship_fixture_with, RUNTIME,
};
use super::tests::m4_fixture_config;
use super::*;
use thala_domain::ids::{ClaimId, ReservationId, StageId};
use thala_domain::job::RuntimeEnvelope;
use thala_domain::next_step::WaitingCondition;

const LAUNCHED_UNIX: u64 = 1_800_000_000;

/// integration 修復的 builder attempt 經 production 的 `launch_job` 啟動（launch 時間 `LAUNCHED_UNIX`），
/// 之後一直沒有收取。`exited` 為真時另寫 process tree exit row（程序已結束、harvest 持續失敗），
/// 否則沒有（逾時取消無法確認 process tree 結束）。
fn launched_unharvested_builder(connection: &Connection, facts: &ClaimFacts, exited: bool) -> Job {
    let ship = &facts.ship_candidates[0];
    let mut job = facts
        .jobs
        .iter()
        .find(|job| job.stage == StageId::from("build"))
        .unwrap()
        .clone();
    let attempt = facts
        .jobs
        .iter()
        .filter(|job| job.stage == StageId::from("build"))
        .map(|job| job.r#ref.attempt)
        .max()
        .unwrap()
        + 1;
    job.r#ref.attempt = attempt;
    job.input.candidate_input = Some(facts.candidates[0].id.clone());
    job.input.ship_candidate_input = Some(ship.id.clone());
    job.reservation = ReservationId::from(format!("p10b-build-reservation-{attempt}"));
    job.state = JobState::Ready;
    job.last_runtime_envelope = None;
    job.current = true;
    thala_store::write::insert_job(connection, &job).unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: RUNTIME.into(),
        pid: 41_000,
        process_start_time: 410,
        process_group_id: 41_000,
        nonce: format!("p10b-build-{attempt}"),
    };
    thala_store::write::launch_job(connection, &job.r#ref, &envelope, LAUNCHED_UNIX).unwrap();
    if exited {
        thala_store::write::record_process_tree_exit(
            connection,
            &job.r#ref,
            RUNTIME,
            "tree_exited",
        )
        .unwrap();
    }
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope);
    job
}

fn tick_step(
    connection: &Connection,
    claim: &ClaimId,
    git: &mut GitCli,
    config: &DaemonConfig,
    now: u64,
) -> NextStep {
    let facts = load_claim_facts_for_tick(connection, claim, RUNTIME, now, config).unwrap();
    let Derivation::Continue(step) =
        derive_core_step_for_tick(connection, &facts, git, config, now).unwrap()
    else {
        panic!("the claim stays open");
    };
    step
}

fn waits_on(step: &NextStep, job: &JobRef) -> bool {
    step.actions().iter().any(|action| {
        matches!(action, NextAction::Waiting(WaitingCondition::RunningJob(running)) if running == job)
    })
}

fn has_ready_job(step: &NextStep) -> bool {
    step.actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(_)))
}

#[test]
fn m5_exit_p10b_stalled_builder_at_retry_limit_blocks_instead_of_waiting_forever() {
    // 兩種停滯：逾時取消無法確認 process tree 結束（沒有 exit row）；程序已結束、harvest 持續失敗。
    for exited in [false, true] {
        let (mut fixture, connection, initial, form) =
            p9_ship_fixture_with(|facts| facts.authorization.retry_limit = 0);
        let facts = integration_failed_ship(&mut fixture, &connection, &initial, &form);
        let claim = facts.claim.id.clone();
        let mut config = m4_fixture_config(&fixture, &facts);
        config.worktree_capacity = 16;
        let job = launched_unharvested_builder(&connection, &facts, exited);
        let stall_after = job_timeout(&config, &job)
            .saturating_add(config.kill_grace_secs)
            .saturating_add(STALLED_RUNNING_JOB_GRACE_SECS);

        // 期限內：照 P9 等它收取（重試數已達上限也一樣）。
        let waiting = tick_step(
            &connection,
            &claim,
            &mut fixture.cli,
            &config,
            LAUNCHED_UNIX + stall_after,
        );
        assert!(
            waits_on(&waiting, &job.r#ref),
            "exited={exited}: {waiting:#?}"
        );
        assert!(!has_ready_job(&waiting), "exited={exited}: {waiting:#?}");

        // 超過期限：照原本的 RetryExhausted 進入阻塞，等待主 agent；不派 successor。
        let now = LAUNCHED_UNIX + stall_after + 1;
        let blocked = tick_step(&connection, &claim, &mut fixture.cli, &config, now);
        assert!(
            blocked.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::RetryExhausted(stage)
                } if stage == &StageId::from("build")
            )),
            "exited={exited}: {blocked:#?}"
        );
        assert!(
            blocked
                .actions()
                .iter()
                .any(|action| matches!(action, NextAction::AskMainAgent(_))),
            "exited={exited}: {blocked:#?}"
        );
        assert!(!has_ready_job(&blocked), "exited={exited}: {blocked:#?}");

        let before = build_attempts(&connection, &claim);
        process_claim(
            &connection,
            &config,
            RUNTIME,
            thala_domain::job::JobIsolation::UidSeparated,
            &mut fixture.cli,
            &claim,
            now,
        )
        .unwrap();
        assert_eq!(
            build_attempts(&connection, &claim),
            before,
            "exited={exited}: a stalled builder must never get a successor"
        );
    }
}

#[test]
fn m5_exit_p10b_stalled_builder_below_retry_limit_keeps_waiting_without_successor() {
    // 重試未達上限（fixture 預設 retry_limit 2，尚未用掉）：停滯也只等待，程序結束未確認前不派 successor。
    let (mut fixture, connection, initial, form) = p9_ship_fixture();
    let facts = integration_failed_ship(&mut fixture, &connection, &initial, &form);
    let claim = facts.claim.id.clone();
    let mut config = m4_fixture_config(&fixture, &facts);
    config.worktree_capacity = 16;
    let job = launched_unharvested_builder(&connection, &facts, false);
    let now = LAUNCHED_UNIX
        .saturating_add(job_timeout(&config, &job))
        .saturating_add(config.kill_grace_secs)
        .saturating_add(STALLED_RUNNING_JOB_GRACE_SECS)
        .saturating_add(1);
    let step = tick_step(&connection, &claim, &mut fixture.cli, &config, now);
    assert!(waits_on(&step, &job.r#ref), "{step:#?}");
    assert!(!has_ready_job(&step), "{step:#?}");
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::Blocked { .. })),
        "{step:#?}"
    );
}

#[test]
fn m5_exit_p10b_tightened_retry_limit_applies_to_stalled_builder() {
    // sol 對 P10 的審查 F：claim 尚未改採、但已載入的最新版授權把重試上限收緊（原始 1、最新 0，
    // 已用 0 次；與審查舉例「原始 2、最新 1、已用 1」同形：最新上限 ≤ 已用 < 原始上限）。domain 以
    // 最新版授權判重試上限，停滯出口也必須用同一份，否則因「已用 < 原始上限」跳過而永遠等待。
    let (mut fixture, connection, initial, form) = p9_ship_fixture_with(|facts| {
        facts.authorization.retry_limit = 1;
        let mut latest = facts.authorization.clone();
        latest.version += 1;
        latest.retry_limit = 0;
        facts.authorization_latest_version = latest.version;
        facts.latest_authorization = Some(latest);
    });
    let facts = integration_failed_ship(&mut fixture, &connection, &initial, &form);
    let claim = facts.claim.id.clone();
    let mut config = m4_fixture_config(&fixture, &facts);
    config.worktree_capacity = 16;
    let job = launched_unharvested_builder(&connection, &facts, false);
    let now = LAUNCHED_UNIX
        .saturating_add(job_timeout(&config, &job))
        .saturating_add(config.kill_grace_secs)
        .saturating_add(STALLED_RUNNING_JOB_GRACE_SECS)
        .saturating_add(1);

    let tick_facts = load_claim_facts_for_tick(&connection, &claim, RUNTIME, now, &config).unwrap();
    assert_eq!(tick_facts.authorization.retry_limit, 1);
    assert_eq!(
        thala_domain::child_claim::effective_authorization(&tick_facts).retry_limit,
        0,
        "the tightened latest authorization is the effective one"
    );

    let blocked = tick_step(&connection, &claim, &mut fixture.cli, &config, now);
    assert!(
        blocked.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::RetryExhausted(stage)
            } if stage == &StageId::from("build")
        )),
        "{blocked:#?}"
    );
    assert!(!has_ready_job(&blocked), "{blocked:#?}");

    let before = build_attempts(&connection, &claim);
    process_claim(
        &connection,
        &config,
        RUNTIME,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut fixture.cli,
        &claim,
        now,
    )
    .unwrap();
    assert_eq!(
        build_attempts(&connection, &claim),
        before,
        "a stalled builder must never get a successor"
    );
}
